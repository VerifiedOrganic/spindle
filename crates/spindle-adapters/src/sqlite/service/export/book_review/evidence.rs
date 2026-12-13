use super::*;
use crate::format::SCENE_RADIX;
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
    let (within, sentence) = match edge {
        BookReviewEvidenceRole::Opening => line
            .match_indices(['.', '!', '?'])
            .find(|(offset, punctuation)| {
                line[offset + punctuation.len()..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
            })
            .map_or((0, line), |(offset, punctuation)| {
                (0, &line[..offset + punctuation.len()])
            }),
        BookReviewEvidenceRole::Closing => line
            .match_indices(['.', '!', '?'])
            .rev()
            .find_map(|(offset, punctuation)| {
                let end = offset + punctuation.len();
                let remainder =
                    line[end..].trim_start_matches(['"', '\'', '”', '’', ')', ']', '}']);
                remainder
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
                    .then_some(line.len() - remainder.len())
            })
            .map_or((0, line), |offset| (offset, &line[offset..])),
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

pub(super) fn review_promise(
    promise: &NarrativePromise,
    book_number: i32,
    last_readable: Option<(i32, i32, bool)>,
    chapters: &ChapterReferences,
    scenes: &SceneReferences,
    visible_events: &BTreeSet<String>,
) -> Result<PromiseReview> {
    let record_hash = source_hash(promise)?;
    let planting = promise.planted_at.clone().into_core();
    let payoff = promise.planned_payoff.clone().map(|p| p.into_core());
    let at_or_before_manuscript = |placement: &StoryPlacement| {
        last_readable.is_some_and(|(chapter, scene, _)| {
            (
                placement.book_number,
                placement.chapter_number,
                placement.scene_order.unwrap_or(0),
            ) <= (book_number, chapter, scene)
        })
    };
    let cursor = last_readable.map(|(chapter, scene, complete)| {
        // A chapter-level status becomes visible when all known slots in
        // that chapter have readable prose.
        story_index(
            book_number,
            chapter,
            if complete {
                SCENE_RADIX as i32 - 1
            } else {
                scene
            },
        )
    });
    let event = cursor.and_then(|cursor| active_event(promise, cursor));
    let event_location_visible = event
        .is_none_or(|event| event.source_scene_id.is_none() || visible_events.contains(&event.id));
    let status = cursor
        .filter(|_| event_location_visible)
        .and_then(|cursor| promise.status_at(cursor));
    let planned_later = payoff.as_ref().is_some_and(|payoff| {
        let due_at = story_index(
            payoff.book_number,
            payoff.chapter_number,
            payoff.scene_order.unwrap_or(SCENE_RADIX as i32 - 1),
        );
        cursor.is_none_or(|cursor| due_at > cursor)
    });
    let event_note = event.filter(|_| status.is_some()).and_then(|event| {
        nonblank(event.note.as_deref())
            .or_else(|| nonblank(event.at.as_ref().and_then(|at| at.note.as_deref())))
    });
    let intent_note = nonblank(planting.note.as_deref())
        .or_else(|| promise.notes.iter().find_map(|note| nonblank(Some(note))));
    let state = if !at_or_before_manuscript(&planting) {
        BookReviewPromiseState::Upcoming
    } else {
        match status
            .map(|status| status.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some(
                "paid_off" | "paid" | "paid-off" | "payoff" | "fulfilled" | "resolved"
                | "abandoned" | "abandon",
            ) => BookReviewPromiseState::Resolved,
            Some("deferred" | "defer") if event_note.is_some() || planned_later => {
                BookReviewPromiseState::Deferred
            }
            _ if planned_later => BookReviewPromiseState::Upcoming,
            None => BookReviewPromiseState::Unknown,
            Some(_) if payoff.is_some() => BookReviewPromiseState::Due,
            Some(_) if intent_note.is_some() => BookReviewPromiseState::Deferred,
            Some(_) => BookReviewPromiseState::Unscheduled,
        }
    };
    let evidence_at = |role, at: &StoryPlacement, event_id: Option<&str>| {
        let mut reference = if at.book_number == book_number {
            at.scene_order
                .and_then(|order| scenes.get(&(at.chapter_number, order)))
                .map(|(_, reference)| reference.clone())
                .or_else(|| {
                    chapters
                        .get(&at.chapter_number)
                        .map(|(_, reference)| reference.clone())
                })
                .unwrap_or_else(|| location(role, at.book_number, at.chapter_number, &record_hash))
        } else {
            location(role, at.book_number, at.chapter_number, &record_hash)
        };
        reference.role = role;
        reference.scene_order = at.scene_order;
        reference.record_id = Some(event_id.unwrap_or(&promise.id).to_owned());
        reference
    };
    let mut evidence = vec![evidence_at(
        BookReviewEvidenceRole::Planting,
        &planting,
        None,
    )];
    if let Some(payoff) = payoff.as_ref() {
        evidence.push(evidence_at(
            BookReviewEvidenceRole::PlannedPayoff,
            payoff,
            None,
        ));
    }
    if let Some(event) = event.filter(|_| status.is_some())
        && let Some(at) = &event.at
    {
        let mut reference = evidence_at(BookReviewEvidenceRole::StatusEvent, at, Some(&event.id));
        if let Some(scene_id) = &event.source_scene_id {
            reference.scene_id = Some(scene_id.clone());
        }
        evidence.push(reference);
    }
    let advisory = if state == BookReviewPromiseState::Due {
        payoff
            .as_ref()
            .filter(|payoff| payoff.book_number == book_number)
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
            recorded_status: status.map(excerpt),
            note: event_note.or(intent_note).map(excerpt),
            evidence,
        },
        advisory,
    })
}

fn active_event(promise: &NarrativePromise, cursor: i64) -> Option<&PromiseStatusEvent> {
    let superseded: BTreeSet<_> = promise
        .status_history
        .iter()
        .filter_map(|event| event.replaces_event_id.as_deref())
        .collect();
    promise
        .status_history
        .iter()
        .filter(|event| !superseded.contains(event.id.as_str()))
        .filter_map(|event| {
            let at = event.at.as_ref()?;
            let position = story_index(
                at.book_number,
                at.chapter_number,
                at.scene_order.unwrap_or(SCENE_RADIX as i32 - 1),
            );
            (position <= cursor).then_some((position, event))
        })
        .max_by_key(|(position, _)| *position)
        .map(|(_, event)| event)
}

fn nonblank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}
