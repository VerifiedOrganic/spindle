use super::*;
use crate::sqlite::import_service::{
    detect_content_rating, import_pass_name, import_review_item_kind_name,
    import_review_severity_name, import_review_status_name, summarize_text,
};
use crate::sqlite::repository::CreateImportReviewItemParams;
use spindle_core::models::{
    ImportChapterSlice, ImportConfidenceLevel, ImportCorrectionPayload, ImportHydrationRecordCount,
    ImportPassName, ImportReviewItemKind, ImportReviewSeverity, ImportReviewStatus,
    SaveSceneDraftInput,
};

impl SqliteSpindleService {
    pub(super) async fn hydrate_scenes(
        &self,
        intent: &HydrationIntent,
        source: &mut HydrationSourceText<'_>,
        chapters: &[ImportChapterSlice],
        corrections: &StructuralCorrections,
        notes: &mut Vec<String>,
    ) -> Result<ImportHydrationRecordCount> {
        let mut counts = ImportHydrationRecordCount {
            entity_type: "scene".to_string(),
            created: 0,
            updated: 0,
            skipped: 0,
        };
        if !intent.include_scenes {
            counts.skipped = chapters.len();
            return Ok(counts);
        }
        for chapter in chapters {
            let reliable = !chapter.scenes.is_empty()
                && chapter.scenes.iter().all(|scene| {
                    matches!(
                        scene.confidence_level,
                        ImportConfidenceLevel::High | ImportConfidenceLevel::Medium
                    )
                });
            let split_chapter = reliable || corrections.reorders_scenes(chapter);
            let slices: Vec<_> = if split_chapter {
                chapter
                    .scenes
                    .iter()
                    .map(|scene| {
                        (
                            scene.segment_id.as_str(),
                            scene.scene_index as i32,
                            Some(&scene.segment_id),
                        )
                    })
                    .collect()
            } else {
                notes.push(format!(
                    "Chapter {}.{} used chapter-level scene hydration because scene segmentation confidence was weak.",
                    chapter.book_number, chapter.chapter_number
                ));
                vec![(
                    chapter.segment_id.as_str(),
                    1,
                    chapter.scenes.first().map(|scene| &scene.segment_id),
                )]
            };
            for (segment_id, scene_order, review_segment) in slices {
                let text = source.segment_text(segment_id)?;
                let (detected_rating, rating_confidence) = detect_content_rating(text);
                let existing = self
                    .repository
                    .find_scene_by_natural_key(
                        &intent.project_id,
                        &intent.branch_id,
                        chapter.book_number,
                        chapter.chapter_number,
                        scene_order,
                    )
                    .await?;
                self.save_draft_on_branch(
                    &intent.branch_id,
                    SaveSceneDraftInput {
                        project_id: intent.project_id.clone(),
                        book_number: chapter.book_number,
                        chapter_number: chapter.chapter_number,
                        scene_order,
                        full_text: text.to_owned(),
                        summary: summarize_text(&text.replace('\n', " "), 180),
                        content_rating: detected_rating.clone(),
                        ..Default::default()
                    },
                )
                .await?;
                if rating_confidence < 0.70 {
                    let mut title = format!(
                        "Review content rating for ch{}.{}",
                        chapter.book_number, chapter.chapter_number
                    );
                    if split_chapter {
                        title.push_str(&format!(" scene {scene_order}"));
                    }
                    self.repository.create_import_review_item(CreateImportReviewItemParams {
                        session_id: intent.session_id.clone(),
                        pass_name: import_pass_name(&ImportPassName::Hydration),
                        item_kind: import_review_item_kind_name(&ImportReviewItemKind::ContentRating),
                        severity: import_review_severity_name(&ImportReviewSeverity::RequiresReview),
                        status: import_review_status_name(&ImportReviewStatus::Open),
                        title,
                        description: format!(
                            "Detected '{}' with confidence {:.2}. The rating may need manual adjustment.",
                            detected_rating.as_str(), rating_confidence
                        ),
                        related_segment_ids: review_segment.into_iter().cloned().collect(),
                        related_entity_ids: Vec::new(),
                        confidence: Some(rating_confidence),
                        proposed_correction: Some(serde_json::to_value(
                            ImportCorrectionPayload::ContentRating {
                                detected_rating: detected_rating.as_str().to_string(),
                                confidence: rating_confidence,
                            },
                        )?),
                        resolver_notes: None,
                    }).await?;
                }
                if existing.is_some() {
                    counts.updated += 1;
                } else {
                    counts.created += 1;
                }
            }
        }
        Ok(counts)
    }
}
