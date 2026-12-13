use super::*;
use crate::format::{SCENE_RADIX, story_index, story_index_from_placement};
use crate::sqlite::records::{NarrativePromise, SceneBeatAnnotation};
use spindle_core::drafting::BookAdvisoryPromiseV1;
use spindle_core::models::{PromiseStatusEvent, StoryPlacement};

pub(super) type ChapterReferences = BTreeMap<i32, (BookReviewSummaryState, BookReviewEvidence)>;
pub(super) type SceneReferences = BTreeMap<(i32, i32), (BookReviewSceneState, BookReviewEvidence)>;

#[derive(Default)]
pub(super) struct PacingEvidence {
    sum: f64,
    count: usize,
    references: Vec<BookReviewEvidence>,
}

impl PacingEvidence {
    pub(super) fn add(
        &mut self,
        annotation: &SceneBeatAnnotation,
        intensity: f64,
        scene: &BookReviewEvidence,
    ) {
        self.count += 1;
        self.sum += intensity;
        if self.references.len() < EVIDENCE_LIMIT {
            self.references.push(BookReviewEvidence {
                role: BookReviewEvidenceRole::SceneIntensity,
                record_id: Some(annotation.id.clone()),
                ..scene.clone()
            });
        }
    }

    pub(super) fn finish(
        self,
        chapter_number: i32,
        chapter_source_hash: &str,
    ) -> Option<BookReviewPacingPoint> {
        (self.count > 0).then(|| BookReviewPacingPoint {
            chapter_number,
            intensity: self.sum / self.count as f64,
            source_hash: chapter_source_hash.to_owned(),
            annotated_scene_count: self.count,
            evidence: self.references,
        })
    }
}

/// The heuristic uses a complete sentence or a standalone opening/closing line.
/// Keep the actual bytes as evidence so the novelist can distinguish a refrain
/// from an incidental match.
pub(super) fn opening_or_closing(
    edge: BookReviewEvidenceRole,
    text: &str,
    scene: &BookReviewEvidence,
) -> Option<(String, BookReviewEvidence)> {
    let trimmed = text.trim();
    let leading = text.len() - text.trim_start().len();
    let (base, line) = match edge {
        BookReviewEvidenceRole::Opening => (0, trimmed.lines().next()?),
        BookReviewEvidenceRole::Closing => {
            let line = trimmed.lines().next_back()?;
            (trimmed.len() - line.len(), line)
        }
        _ => return None,
    };
    let mut boundaries = line
        .match_indices(['.', '!', '?'])
        .filter_map(|(offset, punctuation)| {
            let remainder = line[offset + punctuation.len()..]
                .trim_start_matches(['"', '\'', '”', '’', ')', ']', '}']);
            remainder
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
                .then_some(line.len() - remainder.len())
        });
    let (within, sentence) = match edge {
        BookReviewEvidenceRole::Opening => {
            boundaries.next().map_or((0, line), |end| (0, &line[..end]))
        }
        BookReviewEvidenceRole::Closing => boundaries
            .rfind(|&end| end < line.len())
            .map_or((0, line), |start| (start, &line[start..])),
        _ => return None,
    };
    let exact = sentence.trim();
    if exact.len() > EXCERPT_BYTES || exact.split_whitespace().count() < 3 {
        return None;
    }
    let start = leading + base + within + (sentence.len() - sentence.trim_start().len());
    let key = exact
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some((
        key,
        BookReviewEvidence {
            role: edge,
            start_byte: Some(start),
            end_byte: Some(start + exact.len()),
            excerpt: Some(exact.to_owned()),
            ..scene.clone()
        },
    ))
}

pub(super) struct PromiseReview {
    pub row: BookReviewPromise,
    pub advisory: Option<BookAdvisoryPromiseV1>,
}

#[derive(Serialize)]
pub(super) struct LinkedEventEvidence {
    text_sha256: Option<String>,
}

impl LinkedEventEvidence {
    pub(super) fn from_prose(text: Option<&str>, min_scene_words: usize) -> Self {
        Self {
            text_sha256: text
                .filter(|text| scene_stub_reason(text, min_scene_words).is_none())
                .map(|text| format!("{:x}", Sha256::digest(text.as_bytes()))),
        }
    }
}

pub(super) struct PromiseScope<'a> {
    pub book_number: i32,
    pub last_readable: Option<(i32, i32)>,
    pub chapters: &'a ChapterReferences,
    pub complete_chapters: &'a BTreeSet<i32>,
    pub scenes: &'a SceneReferences,
    pub linked_events: &'a BTreeMap<String, LinkedEventEvidence>,
}

impl PromiseScope<'_> {
    fn cursor(&self) -> Option<i64> {
        self.last_readable.map(|(chapter, scene)| {
            let order = if self.complete_chapters.contains(&chapter) {
                SCENE_RADIX as i32 - 1
            } else {
                scene
            };
            story_index(self.book_number, chapter, order)
        })
    }

    fn readable_placement(&self, at: &StoryPlacement) -> bool {
        at.book_number == self.book_number
            && match at.scene_order {
                Some(order) => self
                    .scenes
                    .get(&(at.chapter_number, order))
                    .is_some_and(|(state, _)| *state == BookReviewSceneState::Readable),
                None => self.complete_chapters.contains(&at.chapter_number),
            }
    }

    fn event_text_sha256(&self, event: &PromiseStatusEvent) -> Option<&str> {
        self.linked_events.get(&event.id)?.text_sha256.as_deref()
    }
}

pub(super) fn review_promise(
    promise: &NarrativePromise,
    scope: &PromiseScope<'_>,
) -> Result<PromiseReview> {
    let record_hash = source_hash(promise)?;
    let planting = promise.planted_at.clone().into_core();
    let payoff = promise.planned_payoff.clone().map(|p| p.into_core());
    let cursor = scope.cursor();
    let planted =
        cursor.is_some_and(|cursor| story_index_from_placement(&promise.planted_at) <= cursor);
    let (recorded_status, event) = cursor
        .filter(|_| planted)
        .map(|cursor| scoped_status(promise, cursor, scope.linked_events))
        .unwrap_or_default();
    let status = recorded_status.filter(|_| event.is_none_or(|event| event.at.is_some()));
    let planned_later = payoff
        .as_ref()
        .is_some_and(|payoff| cursor.is_none_or(|cursor| chapter_end_position(payoff) > cursor));
    let event_note = event.and_then(|event| {
        nonblank(event.note.as_deref())
            .or_else(|| nonblank(event.at.as_ref().and_then(|at| at.note.as_deref())))
    });
    let intent_note = nonblank(planting.note.as_deref())
        .or_else(|| promise.notes.iter().find_map(|note| nonblank(Some(note))));
    let state = if !planted {
        BookReviewPromiseState::Upcoming
    } else {
        match status
            .map(|status| status.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("paid_off" | "paid" | "paid-off" | "payoff" | "fulfilled" | "resolved") => {
                if event
                    .and_then(|event| scope.event_text_sha256(event))
                    .is_some()
                {
                    BookReviewPromiseState::Resolved
                } else {
                    BookReviewPromiseState::Unknown
                }
            }
            Some("abandoned" | "abandon") => BookReviewPromiseState::Resolved,
            Some("deferred" | "defer") if event_note.is_some() || planned_later => {
                BookReviewPromiseState::Deferred
            }
            _ if planned_later => BookReviewPromiseState::Upcoming,
            None => BookReviewPromiseState::Unknown,
            Some(_)
                if payoff
                    .as_ref()
                    .is_some_and(|at| scope.readable_placement(at)) =>
            {
                BookReviewPromiseState::Due
            }
            Some(_) if payoff.is_some() => BookReviewPromiseState::Unknown,
            Some(_) if intent_note.is_some() => BookReviewPromiseState::Deferred,
            Some(_) => BookReviewPromiseState::Unscheduled,
        }
    };
    let evidence_at = |role, at: &StoryPlacement| {
        let mut reference = if at.book_number == scope.book_number {
            at.scene_order
                .and_then(|order| scope.scenes.get(&(at.chapter_number, order)))
                .map(|(state, reference)| {
                    let mut reference = reference.clone();
                    if *state != BookReviewSceneState::Readable {
                        reference.text_sha256 = None;
                    }
                    reference
                })
                .or_else(|| {
                    scope
                        .chapters
                        .get(&at.chapter_number)
                        .map(|(_, reference)| reference.clone())
                })
                .unwrap_or_else(|| location(role, at.book_number, at.chapter_number, &record_hash))
        } else {
            location(role, at.book_number, at.chapter_number, &record_hash)
        };
        reference.role = role;
        reference.scene_order = at.scene_order;
        reference.record_id = Some(promise.id.clone());
        reference
    };
    let mut evidence = vec![evidence_at(BookReviewEvidenceRole::Planting, &planting)];
    if let Some(payoff) = payoff.as_ref() {
        evidence.push(evidence_at(BookReviewEvidenceRole::PlannedPayoff, payoff));
    }
    if let Some(event) = event
        && let Some(at) = &event.at
    {
        let mut reference = location(
            BookReviewEvidenceRole::StatusEvent,
            at.book_number,
            at.chapter_number,
            &record_hash,
        );
        if at.book_number == scope.book_number {
            reference.chapter_id = scope
                .chapters
                .get(&at.chapter_number)
                .and_then(|(_, chapter)| chapter.chapter_id.clone());
        }
        reference.record_id = Some(event.id.clone());
        reference.scene_order = at.scene_order;
        reference.scene_id = event.source_scene_id.clone();
        reference.text_sha256 = scope.event_text_sha256(event).map(str::to_owned);
        evidence.push(reference);
    }
    let advisory = if state == BookReviewPromiseState::Due {
        payoff
            .as_ref()
            .filter(|payoff| payoff.book_number == scope.book_number)
            .and_then(|payoff| {
                Some(BookAdvisoryPromiseV1 {
                    promise_id: promise.id.clone(),
                    description: excerpt(&promise.description),
                    status: excerpt(status?),
                    planted_chapter: u32::try_from(planting.chapter_number).ok()?,
                    planned_payoff_chapter: Some(u32::try_from(payoff.chapter_number).ok()?),
                    source_hash: record_hash.clone(),
                })
            })
    } else {
        None
    };
    Ok(PromiseReview {
        row: BookReviewPromise {
            promise_id: promise.id.clone(),
            description: excerpt(&promise.description),
            state,
            source_hash: record_hash,
            recorded_status: recorded_status.map(excerpt),
            note: event_note.or(intent_note).map(excerpt),
            evidence,
        },
        advisory,
    })
}

fn chapter_end_position(at: &StoryPlacement) -> i64 {
    story_index(
        at.book_number,
        at.chapter_number,
        at.scene_order.unwrap_or(SCENE_RADIX as i32 - 1),
    )
}

/// Apply branch visibility before interpreting corrections. A scoped undated
/// transition can make the state unknown, while a foreign event can never
/// cancel an applicable dated status.
fn scoped_status<'a>(
    promise: &'a NarrativePromise,
    cursor: i64,
    linked_events: &BTreeMap<String, LinkedEventEvidence>,
) -> (Option<&'a str>, Option<&'a PromiseStatusEvent>) {
    let visible = |event: &PromiseStatusEvent| {
        (event.source_scene_id.is_none() && event.source_branch_id.is_none())
            || linked_events.contains_key(&event.id)
    };
    let superseded: BTreeSet<&str> = promise
        .status_history
        .iter()
        .filter(|event| visible(event))
        .filter_map(|event| event.replaces_event_id.as_deref())
        .collect();
    let mut selected = None;
    let mut undated = None;
    let mut foreign = false;
    for (index, event) in promise.status_history.iter().enumerate() {
        if superseded.contains(event.id.as_str()) {
            continue;
        }
        let position = event.at.as_ref().map(chapter_end_position);
        if position.is_some_and(|position| position > cursor) {
            continue;
        }
        if !visible(event) {
            foreign = true;
        } else if let Some(position) = position {
            if selected.is_none_or(|(last, _, _)| position >= last) {
                selected = Some((position, index, event));
            }
        } else {
            undated = Some((index, event));
        }
    }
    let dated = selected.map(|(_, index, event)| (index, event));
    if let Some((_, event)) = dated
        .into_iter()
        .chain(undated)
        .max_by_key(|(index, _)| *index)
    {
        return (Some(&event.status), Some(event));
    }
    let initial = promise
        .status_history
        .first()
        .map_or(promise.status.as_str(), |event| {
            event.previous_status.as_str()
        });
    ((!foreign && initial == "planted").then_some(initial), None)
}

fn nonblank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}
