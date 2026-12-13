//! Apply review decisions to the source slices without changing their identities.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use spindle_core::models::{
    ImportChapterSlice, ImportCorrectionPayload, ImportResumeSnapshotSummary, ImportSceneSlice,
};

use crate::format::{CHAPTER_RADIX, SCENE_RADIX};
use crate::sqlite::import::final_state::{resume_position_label, resume_source_scene};
use crate::sqlite::import_service::hydration_mapped_book;
use crate::sqlite::records::{Chapter, ImportReviewItem, ImportSegment, Scene};

pub(in crate::sqlite::service) fn is_structural_review(item: &ImportReviewItem) -> bool {
    item.item_kind == "structure"
        || item
            .proposed_correction
            .as_ref()
            .and_then(|payload| payload.get("kind"))
            .and_then(|kind| kind.as_str())
            == Some("structural")
}

pub(in crate::sqlite::service) fn effective_structure(
    source: &[ImportChapterSlice],
    decisions: &[ImportReviewItem],
) -> Result<Vec<ImportChapterSlice>> {
    Ok(StructuralCorrections::from_reviews(source, decisions)?.project(source))
}

pub(super) fn chapters_by_source_book(
    source: &[ImportChapterSlice],
) -> BTreeMap<i32, Vec<&ImportChapterSlice>> {
    let mut chapters_by_book = BTreeMap::<_, Vec<_>>::new();
    for chapter in source {
        chapters_by_book
            .entry(chapter.book_number)
            .or_default()
            .push(chapter);
    }
    chapters_by_book
}

pub(super) struct ChapterDestination<'a> {
    pub(super) source: &'a ImportChapterSlice,
    pub(super) number: i32,
    pub(super) exists: bool,
}

#[derive(Default)]
pub(super) struct StructuralCorrections {
    pub(super) chapter_destinations: BTreeMap<String, i32>,
    pub(super) scene_orders: BTreeMap<String, usize>,
}

impl StructuralCorrections {
    pub(super) fn from_reviews(
        source: &[ImportChapterSlice],
        decisions: &[ImportReviewItem],
    ) -> Result<Self> {
        let mut applied = decisions
            .iter()
            .filter(|item| item.status == "applied" && item.structural_placement_accepted)
            .peekable();
        let mut corrections = Self::default();
        if applied.peek().is_none() {
            return Ok(corrections);
        }
        let mut segments = BTreeMap::new();
        for chapter in source {
            segments.insert(chapter.segment_id.as_str(), (chapter, None));
            for scene in &chapter.scenes {
                segments.insert(scene.segment_id.as_str(), (chapter, Some(scene)));
            }
        }
        for item in applied {
            corrections
                .add_review(item, &segments)
                .with_context(|| format!("invalid structural review {}", item.id))?;
        }
        let mut chapter_slots = BTreeSet::new();
        for chapter in source {
            if let Some(&destination) = corrections.chapter_destinations.get(&chapter.segment_id) {
                ensure!(
                    chapter_slots.insert((chapter.book_number, destination)),
                    "multiple structural corrections claim chapter {}.{destination}",
                    chapter.book_number
                );
            }
            if corrections.reorders_scenes(chapter) {
                let mut scene_slots = BTreeSet::new();
                for scene in &chapter.scenes {
                    let order = corrections.scene_order(scene);
                    ensure!(
                        scene_slots.insert(order),
                        "structural correction would put multiple scenes at order {order} in chapter segment {}",
                        chapter.segment_id
                    );
                }
            }
        }
        Ok(corrections)
    }

    pub(super) fn plan_chapters<'a>(
        &self,
        book: i32,
        source: &[&'a ImportChapterSlice],
        existing: &[Chapter],
    ) -> Result<Vec<ChapterDestination<'a>>> {
        let mut assigned = BTreeSet::new();
        let mut destinations = Vec::with_capacity(source.len());
        for (ordinal, &chapter) in source.iter().enumerate() {
            let explicit = self.chapter_destinations.get(&chapter.segment_id);
            let number = match (explicit, existing.get(ordinal)) {
                (Some(&number), _) => number,
                (None, Some(chapter)) => chapter.chapter_number,
                (None, None) => {
                    let last = existing.last().map_or(0, |chapter| chapter.chapter_number);
                    last.checked_add(i32::try_from(ordinal - existing.len() + 1)?)
                        .context("chapter number is out of range")?
                }
            };
            ensure!(
                assigned.insert(number),
                "import chapter collision at book {book}, chapter {number}: multiple source chapters claim this slot"
            );
            let exists = existing
                .binary_search_by_key(&number, |chapter| chapter.chapter_number)
                .is_ok();
            ensure!(
                exists || (0..CHAPTER_RADIX as i32).contains(&number),
                "import chapter {number} is out of range for book {book}"
            );
            destinations.push(ChapterDestination {
                source: chapter,
                number,
                exists,
            });
        }
        Ok(destinations)
    }

    pub(super) fn validate_destination_occupancy(
        &self,
        book: i32,
        slot: &ChapterDestination<'_>,
        occupied_scenes: &[Scene],
        include_scenes: bool,
    ) -> Result<()> {
        let chapter = slot.number;
        let scenes_in_chapter = occupied_scenes
            .iter()
            .filter(|scene| scene.book_number == book && scene.chapter_number == chapter);
        if self
            .chapter_destinations
            .contains_key(&slot.source.segment_id)
        {
            ensure!(
                scenes_in_chapter.clone().next().is_none(),
                "import chapter collision at book {book}, chapter {chapter}: the target branch already contains prose"
            );
        }
        if include_scenes {
            for scene in &slot.source.scenes {
                if let Some(&order) = self.scene_orders.get(&scene.segment_id) {
                    ensure!(
                        !scenes_in_chapter
                            .clone()
                            .any(|existing| existing.scene_order == order as i32),
                        "import scene collision at book {book}, chapter {chapter}, scene {order}: the target branch already contains prose"
                    );
                }
            }
        }
        Ok(())
    }

    fn add_review(
        &mut self,
        item: &ImportReviewItem,
        segments: &BTreeMap<&str, (&ImportChapterSlice, Option<&ImportSceneSlice>)>,
    ) -> Result<()> {
        ensure!(
            item.item_kind == "structure" && item.pass_name == "structural_analysis",
            "a structural correction requires a structural analysis review item"
        );
        let payload = item
            .proposed_correction
            .clone()
            .context("an applied structural review requires a correction")?;
        let ImportCorrectionPayload::Structural {
            chapter_number,
            scene_order,
            pov_character_name,
            segment_ids,
        } = serde_json::from_value(payload)?
        else {
            bail!("incompatible payload for a structural review");
        };

        let requested: BTreeSet<_> = segment_ids.iter().map(String::as_str).collect();
        let related: BTreeSet<_> = item
            .related_segment_ids
            .iter()
            .map(String::as_str)
            .collect();
        ensure!(
            !requested.is_empty()
                && requested.len() == segment_ids.len()
                && related.len() == item.related_segment_ids.len()
                && requested == related,
            "correction segment IDs must match the review item's distinct source segments"
        );
        let targets = requested
            .iter()
            .map(|id| {
                segments
                    .get(id)
                    .copied()
                    .with_context(|| format!("source segment {id} is absent from this import"))
            })
            .collect::<Result<Vec<_>>>()?;
        let (chapter, scene, chapter_bound) = match targets.as_slice() {
            [(chapter, scene)] => (*chapter, *scene, scene.is_none()),
            [(chapter, None), (parent, Some(scene))] | [(parent, Some(scene)), (chapter, None)]
                if chapter.segment_id == parent.segment_id =>
            {
                (*chapter, Some(*scene), true)
            }
            _ => bail!(
                "a correction must target a chapter, a scene, or a scene with its parent chapter"
            ),
        };

        // Older slicers echoed the existing guess in their proposed correction.
        // A changed POV cannot be stored on the canonical scene.
        ensure!(
            pov_character_name.is_none()
                || pov_character_name.as_deref()
                    == scene.and_then(|slice| slice.pov_guess.as_ref()?.character_name.as_deref()),
            "changing POV is unsupported during import hydration"
        );
        ensure!(
            chapter_number.is_some() || scene_order.is_some(),
            "a structural correction requires a chapter number or scene order"
        );

        if let Some(destination) = chapter_number {
            ensure!(
                chapter_bound,
                "a chapter destination requires its chapter segment ID"
            );
            ensure!(
                (1..CHAPTER_RADIX as i32).contains(&destination),
                "chapter destination {destination} is out of range"
            );
            ensure!(
                self.chapter_destinations
                    .insert(chapter.segment_id.clone(), destination)
                    .is_none_or(|previous| previous == destination),
                "conflicting destinations for chapter segment {}",
                chapter.segment_id
            );
        }
        if let Some(order) = scene_order {
            let scene = scene.context("a scene order requires its scene segment ID")?;
            ensure!(
                (1..SCENE_RADIX as i32).contains(&order),
                "scene order {order} is out of range"
            );
            let order = order as usize;
            ensure!(
                self.scene_orders
                    .insert(scene.segment_id.clone(), order)
                    .is_none_or(|previous| previous == order),
                "conflicting orders for scene segment {}",
                scene.segment_id
            );
        }
        Ok(())
    }

    pub(super) fn reorders_scenes(&self, chapter: &ImportChapterSlice) -> bool {
        chapter
            .scenes
            .iter()
            .any(|scene| self.scene_orders.contains_key(&scene.segment_id))
    }

    fn scene_order(&self, scene: &ImportSceneSlice) -> usize {
        self.scene_orders
            .get(&scene.segment_id)
            .copied()
            .unwrap_or(scene.scene_index)
    }

    pub(super) fn map_resume_snapshot(
        &self,
        snapshot: &mut ImportResumeSnapshotSummary,
        source: &[ImportChapterSlice],
        segments: &[ImportSegment],
        book_numbers: &BTreeMap<i32, i32>,
        chapter_numbers: &BTreeMap<&str, i32>,
    ) {
        // Generated snapshots describe the position immediately after the last
        // source scene. Reuse its original identity so a repeated chapter label
        // or a reordered scene cannot redirect the continuation.
        let resume_scene = resume_source_scene(segments).filter(|scene| {
            scene.book_number.unwrap_or(1) == i64::from(snapshot.book_number)
                && scene.chapter_number.unwrap_or(1) == i64::from(snapshot.chapter_number)
                && scene.scene_order.and_then(|order| order.checked_add(1))
                    == snapshot.scene_order.map(i64::from)
        });
        let chapter = resume_scene
            .and_then(|scene| scene.parent_segment_id.as_deref())
            .and_then(|id| source.iter().find(|chapter| chapter.segment_id == id))
            .or_else(|| {
                source.iter().rev().find(|chapter| {
                    chapter.book_number == snapshot.book_number
                        && chapter.chapter_number == snapshot.chapter_number
                })
            });
        let original_label = resume_position_label(
            snapshot.book_number,
            snapshot.chapter_number,
            snapshot.scene_order,
        );
        if let Some(chapter) = chapter {
            if let Some(&number) = chapter_numbers.get(chapter.segment_id.as_str()) {
                snapshot.chapter_number = number;
            }
            let corrected_order = if let Some(scene) = resume_scene {
                self.scene_orders
                    .get(&scene.id)
                    .map(|&order| order as i32 + 1)
            } else {
                chapter
                    .scenes
                    .iter()
                    .find(|scene| Some(scene.scene_index as i32) == snapshot.scene_order)
                    .and_then(|scene| self.scene_orders.get(&scene.segment_id))
                    .map(|&order| order as i32)
            };
            if let Some(order) = corrected_order {
                snapshot.scene_order = Some(order);
            }
        }

        snapshot.book_number = hydration_mapped_book(book_numbers, snapshot.book_number);
        let corrected_label = resume_position_label(
            snapshot.book_number,
            snapshot.chapter_number,
            snapshot.scene_order,
        );
        if let Some(suffix) = snapshot.summary.strip_prefix(&original_label)
            && (suffix.starts_with('.') || suffix.starts_with(" at "))
            && original_label != corrected_label
        {
            snapshot.summary = format!("{corrected_label}{suffix}");
        }
    }

    pub(super) fn project(&self, source: &[ImportChapterSlice]) -> Vec<ImportChapterSlice> {
        let mut projected = source.to_vec();
        for chapter in &mut projected {
            if let Some(&destination) = self.chapter_destinations.get(&chapter.segment_id) {
                chapter.chapter_number = destination;
            }
            for scene in &mut chapter.scenes {
                scene.scene_index = self.scene_order(scene);
            }
            chapter.scenes.sort_by_key(|scene| scene.scene_index);
        }
        projected.sort_by_key(|chapter| (chapter.book_number, chapter.chapter_number));
        projected
    }
}
