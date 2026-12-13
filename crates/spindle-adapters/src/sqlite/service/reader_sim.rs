use super::*;
use spindle_core::models::{ReaderContract, ReaderObservation, ReaderReactions};

impl SqliteSpindleService {
    /// Run the cumulative reader-simulation pass for a single chapter (evolution
    /// §3.6, P3.4). Concatenates the given scenes' prose in spine order, derives
    /// the reader persona from the project's reader contract, folds in the prior
    /// notes (the reader's rolling memory), dispatches through the
    /// `reader_sim` → `review` fallback ladder (§2.3, mirroring the mine ladder)
    /// gated at `rating`, and parses strict JSON out. Never mutates canon — this
    /// is enrichment, not a gate. Honest outcomes (I8): `skipped` on no cleared
    /// route / transport error / no prose (never fakes a clean read), `unparsed`
    /// on malformed output (prior notes preserved so the reader loses no memory),
    /// `read` otherwise.
    pub async fn reader_sim_chapter(
        &self,
        input: spindle_core::models::ReaderSimChapterInput,
    ) -> Result<spindle_core::models::ReaderSimChapterOutcome> {
        self.repository.get_project(&input.project_id).await?;
        let mut resolved_scenes = Vec::new();
        for scene_id in &input.scene_ids {
            let scene = self.repository.get_scene(scene_id).await?;
            if scene.project_id != input.project_id {
                anyhow::bail!(
                    "scene {} does not belong to project {}",
                    scene_id,
                    input.project_id
                );
            }
            resolved_scenes.push(scene);
        }
        resolved_scenes.sort_by_key(|s| (s.book_number, s.chapter_number, s.scene_order));
        if let Some(first) = resolved_scenes.first() {
            anyhow::ensure!(
                resolved_scenes
                    .iter()
                    .all(|s| s.branch_id == first.branch_id
                        && s.book_number == first.book_number
                        && s.chapter_number == first.chapter_number),
                "reader simulation scenes must belong to one chapter and branch"
            );
        }
        let rating = max_scene_rating(&resolved_scenes)
            .into_iter()
            .chain(input.rating)
            .max_by_key(|rating| match rating.to_ascii_lowercase().as_str() {
                "explicit" => 3,
                "mature" => 2,
                "teen" => 1,
                _ => 0,
            });
        let style = match resolved_scenes.first() {
            Some(first) => {
                self.style_directive_for(&input.project_id, &first.branch_id)
                    .await?
            }
            None => spindle_core::style::StyleDirective::default(),
        };
        let usable = resolved_scenes
            .iter()
            .all(|scene| scene_stub_reason(&scene.full_text, 1).is_none());
        let (outcome, _) = self
            .read_available_chapter(
                &input.project_id,
                &resolved_scenes,
                &style,
                rating,
                &input.prior_notes,
                usable,
            )
            .await?;
        Ok(outcome)
    }

    /// Use the already-resolved prose and reader settings from the receipt snapshot.
    pub(in crate::sqlite) async fn read_available_chapter(
        &self,
        project_id: &str,
        scenes: &[crate::sqlite::records::Scene],
        style: &spindle_core::style::StyleDirective,
        rating: Option<String>,
        prior_notes: &str,
        complete: bool,
    ) -> Result<(
        spindle_core::models::ReaderSimChapterOutcome,
        Option<Vec<String>>,
    )> {
        use crate::ai::{ModelRequest, RouteClearanceError};
        use spindle_core::models::ReaderSimChapterOutcome;

        let available = scenes
            .iter()
            .filter(|scene| scene_stub_reason(&scene.full_text, 1).is_none())
            .collect::<Vec<_>>();
        if available.is_empty() {
            return Ok((
                ReaderSimChapterOutcome {
                    open_questions: None,
                    status: "skipped".to_string(),
                    engagement: "skipped".to_string(),
                    notes: String::new(),
                    concerns: Vec::new(),
                    skip_reason: Some("no prose".to_string()),
                    reactions: None,
                },
                None,
            ));
        }

        let contract = ReaderContract {
            promise: style.promise.clone(),
            style_notes: style.style_notes.clone(),
            boundaries: style.boundaries.clone(),
        };
        let prose = available
            .iter()
            .map(|scene| {
                format!(
                    "[chapter {} scene {}]\n{}",
                    scene.chapter_number, scene.scene_order, scene.full_text
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let prose = if complete {
            prose
        } else {
            format!("[Only part of this chapter is available.]\n{prose}")
        };
        let prompt = build_reader_sim_prompt(&contract, style, prior_notes, &prose);

        // Fallback ladder (§2.3): reader_sim → review (on NoRoute) → skip. The
        // chokepoint inside complete() gates the rating for the uncleared case,
        // so no prose leaves for an uncleared agent.
        let response = match self
            .repository
            .model_router()
            .complete(&ModelRequest {
                route: "reader_sim".to_string(),
                prompt: prompt.clone(),
                rating: rating.clone(),
                context: Some(crate::ai::RequestContext {
                    project_id: Some(project_id.to_owned()),
                    scene_id: available.first().map(|s| s.id.clone()),
                    ..Default::default()
                }),
            })
            .await
        {
            Ok(response) => response,
            Err(err) => {
                let is_no_route = matches!(
                    err.downcast_ref::<RouteClearanceError>(),
                    Some(RouteClearanceError::NoRoute { .. })
                );
                if is_no_route {
                    // Retry via the review route (same rating).
                    match self
                        .repository
                        .model_router()
                        .complete(&ModelRequest {
                            route: "review".to_string(),
                            prompt: prompt.clone(),
                            rating: rating.clone(),
                            context: Some(crate::ai::RequestContext {
                                project_id: Some(project_id.to_owned()),
                                scene_id: available.first().map(|s| s.id.clone()),
                                ..Default::default()
                            }),
                        })
                        .await
                    {
                        Ok(response) => response,
                        Err(review_err) => {
                            return Ok((reader_sim_skip_outcome(&review_err, "review"), None));
                        }
                    }
                } else {
                    return Ok((reader_sim_skip_outcome(&err, "reader_sim"), None));
                }
            }
        };

        // Strict parse; malformed → keep prior notes, engagement "unparsed",
        // never guess (I8). The reader loses no memory.
        match (!response.truncated)
            .then(|| parse_reader_sim_output(&response.output))
            .flatten()
        {
            Some(parsed) => Ok((
                ReaderSimChapterOutcome {
                    open_questions: parsed.open_questions,
                    status: if complete { "read" } else { "partial" }.to_string(),
                    engagement: parsed.engagement,
                    notes: parsed.notes,
                    concerns: parsed.concerns,
                    skip_reason: None,
                    reactions: parsed.reactions.map(|raw| bind_reactions(raw, &available)),
                },
                parsed.safe_plot_questions,
            )),
            None => Ok((
                ReaderSimChapterOutcome {
                    open_questions: None,
                    status: "unparsed".to_string(),
                    engagement: "unparsed".to_string(),
                    notes: prior_notes.to_owned(),
                    concerns: Vec::new(),
                    skip_reason: None,
                    reactions: None,
                },
                None,
            )),
        }
    }
}

fn bind_reactions(
    raw: RawReaderReactions,
    available: &[&crate::sqlite::records::Scene],
) -> ReaderReactions {
    let decision = raw
        .decision
        .and_then(|value| serde_json::from_value(value).ok());
    let reason = raw
        .reason
        .filter(|reason| !reason.trim().is_empty())
        .map(|reason| crate::format::truncate_to_bytes(reason.trim(), 1000).to_owned());
    let observations = raw
        .observations
        .into_iter()
        .filter_map(|value| serde_json::from_value::<RawReaderObservation>(value).ok())
        .filter(|observation| !observation.description.trim().is_empty())
        .take(12)
        .map(|observation| ReaderObservation {
            kind: observation.kind,
            description: crate::format::truncate_to_bytes(observation.description.trim(), 1000)
                .to_owned(),
            scene_order: observation.scene_order,
            evidence: observation
                .scene_order
                .zip(observation.quote)
                .and_then(|(order, quote)| locate_reader_quote(available, order, quote)),
        })
        .collect();
    ReaderReactions {
        decision,
        reason,
        observations,
    }
}

fn locate_reader_quote(
    available: &[&crate::sqlite::records::Scene],
    scene_order: i32,
    quote: String,
) -> Option<spindle_core::drafting::ChapterConcernAnchorV1> {
    use sha2::{Digest, Sha256};

    if quote.trim().is_empty() || quote.len() > 1000 {
        return None;
    }
    let mut matches = available
        .iter()
        .filter(|scene| scene.scene_order == scene_order);
    let scene = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let start_byte = scene.full_text.find(&quote)?;
    // Start at the next character boundary to detect overlapping occurrences.
    let next_byte = start_byte + quote.chars().next()?.len_utf8();
    if scene.full_text[next_byte..].contains(&quote) {
        return None;
    }
    Some(spindle_core::drafting::ChapterConcernAnchorV1 {
        scene_id: scene.id.clone(),
        text_sha256: format!("{:x}", Sha256::digest(scene.full_text.as_bytes())),
        start_byte,
        end_byte: start_byte + quote.len(),
        exact_quote: quote,
    })
}
