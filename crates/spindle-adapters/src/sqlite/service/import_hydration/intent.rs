use super::structure::ChapterDestination;
use super::*;
use crate::sqlite::import::sha256_hex;
use crate::sqlite::import_service::{
    character_dossier_summaries_from_records, narrative_dossier_summary_from_record,
    resume_snapshot_summary_from_record, structural_summary_from_records,
    world_dossier_summary_from_record,
};
use crate::sqlite::records::{ImportReviewItem, ImportSegment, ImportSourceDocument, Scene};
use spindle_core::models::{
    ImportChapterSlice, ImportCharacterDossierSummary, ImportNarrativeDossierSummary,
    ImportResumeSnapshotSummary, ImportStructuralAnalysisSummary, ImportWorldDossierSummary,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct HydrationSnapshot {
    pub(super) documents: Vec<ImportSourceDocument>,
    pub(super) segments: Vec<ImportSegment>,
    pub(super) structure: ImportStructuralAnalysisSummary,
    pub(super) source_chapters: Vec<ImportChapterSlice>,
    pub(super) corrections: StructuralCorrections,
    pub(super) character_dossiers: Vec<ImportCharacterDossierSummary>,
    pub(super) world: Option<ImportWorldDossierSummary>,
    pub(super) narrative: Option<ImportNarrativeDossierSummary>,
    pub(super) final_state: Option<ImportResumeSnapshotSummary>,
    pub(super) review_items: Vec<ImportReviewItem>,
}

fn digest(value: &impl serde::Serialize) -> Result<String> {
    Ok(sha256_hex(&serde_json::to_vec(value)?))
}

impl HydrationSnapshot {
    pub(super) fn intent(
        &self,
        input: &ImportHydrateBibleInput,
        project_id: &str,
        branch_id: &str,
    ) -> Result<HydrationIntent> {
        let mut applied_placement: Vec<_> = self
            .review_items
            .iter()
            .filter(|item| item.status == "applied" && item.structural_placement_accepted)
            .map(|item| {
                (
                    &item.id,
                    &item.related_segment_ids,
                    &item.proposed_correction,
                )
            })
            .collect();
        applied_placement.sort_unstable_by_key(|item| item.0);
        // Slicing uses persisted byte offsets and document links. Resume
        // placement also uses positions on raw scene rows that the projected
        // chapter summary does not expose.
        let mut segment_placement: Vec<_> = self
            .segments
            .iter()
            .map(|segment| {
                (
                    &segment.id,
                    &segment.source_document_id,
                    &segment.parent_segment_id,
                    &segment.segment_type,
                    segment.source_order,
                    (
                        segment.book_number,
                        segment.chapter_number,
                        segment.scene_order,
                    ),
                    (segment.start_offset, segment.end_offset),
                )
            })
            .collect();
        segment_placement.sort_unstable_by_key(|segment| segment.0);
        Ok(HydrationIntent {
            session_id: input.session_id.clone(),
            project_id: project_id.to_owned(),
            branch_id: branch_id.to_owned(),
            include_scenes: input.include_scenes,
            structure_digest: digest(&(
                &self.structure,
                &self.source_chapters,
                segment_placement,
                &self.character_dossiers,
                &self.world,
                &self.narrative,
                &self.final_state,
            ))?,
            decision_revision: digest(&applied_placement)?,
        })
    }
}

impl SqliteSpindleService {
    pub(super) async fn load_hydration_snapshot(
        &self,
        session_id: &str,
    ) -> Result<HydrationSnapshot> {
        let documents = self
            .repository
            .list_import_source_documents(session_id)
            .await?;
        let segments = self.repository.list_import_segments(session_id).await?;
        let mut structure = structural_summary_from_records(&documents, &segments, 0)?;
        let review_items = self.repository.list_import_review_items(session_id).await?;
        let source_chapters = std::mem::take(&mut structure.chapters);
        let corrections = StructuralCorrections::from_reviews(&source_chapters, &review_items)?;
        structure.chapters = corrections.project(&source_chapters);
        let character_dossiers = character_dossier_summaries_from_records(
            &self
                .repository
                .list_import_character_dossiers(session_id)
                .await?,
        )?;
        let world = self
            .repository
            .find_import_world_dossier(session_id)
            .await?
            .map(world_dossier_summary_from_record)
            .transpose()?;
        let narrative = self
            .repository
            .find_import_narrative_dossier(session_id)
            .await?
            .map(narrative_dossier_summary_from_record)
            .transpose()?;
        let final_state = self
            .repository
            .find_import_resume_snapshot(session_id)
            .await?
            .map(resume_snapshot_summary_from_record)
            .transpose()?;
        Ok(HydrationSnapshot {
            documents,
            segments,
            structure,
            source_chapters,
            corrections,
            character_dossiers,
            world,
            narrative,
            final_state,
            review_items,
        })
    }

    pub(super) async fn scene_placement_digest(
        &self,
        intent: &HydrationIntent,
        chapters: &BTreeMap<String, HydratedChapter>,
    ) -> Result<String> {
        let visible = self
            .repository
            .list_scenes_resolved_for_branch(&intent.project_id, &intent.branch_id)
            .await?;
        scene_placement_digest(chapters, &visible)
    }

    pub(super) async fn validate_hydration_scene_placement(
        &self,
        intent: &HydrationIntent,
        placement: &HydrationPlacement,
        source_chapters: &[ImportChapterSlice],
        corrections: &StructuralCorrections,
    ) -> Result<()> {
        let chapters = self
            .repository
            .list_chapters_by_project(&intent.project_id)
            .await?;
        let visible = self
            .repository
            .list_scenes_resolved_for_branch(&intent.project_id, &intent.branch_id)
            .await?;
        let scene_digest = scene_placement_digest(&placement.chapters, &visible)?;
        anyhow::ensure!(
            placement.scene_digest.as_deref() == Some(&scene_digest),
            "destination scenes changed since hydration; start a new import or choose another destination"
        );
        let by_id: BTreeMap<_, _> = chapters
            .iter()
            .map(|chapter| (chapter.id.as_str(), chapter))
            .collect();
        for source in source_chapters {
            let destination = placement
                .chapters
                .get(&source.segment_id)
                .context("missing hydrated chapter placement")?;
            anyhow::ensure!(
                by_id.get(destination.id.as_str()).is_some_and(|chapter| {
                    chapter.book_number == destination.book_number
                        && chapter.chapter_number == destination.chapter_number
                }),
                "destination chapter placement changed since hydration; start a new import or choose another destination"
            );
            corrections.validate_destination_occupancy(
                destination.book_number,
                &ChapterDestination {
                    source,
                    number: destination.chapter_number,
                    exists: true,
                },
                &visible,
                true,
            )?;
        }
        Ok(())
    }
}

fn scene_placement_digest(
    chapters: &BTreeMap<String, HydratedChapter>,
    scenes: &[Scene],
) -> Result<String> {
    let positions: BTreeSet<_> = chapters
        .values()
        .map(|chapter| (chapter.book_number, chapter.chapter_number))
        .collect();
    let mut scenes: Vec<_> = scenes
        .iter()
        .filter(|scene| positions.contains(&(scene.book_number, scene.chapter_number)))
        .collect();
    scenes.sort_unstable_by_key(|scene| &scene.id);
    digest(&scenes)
}

/// Use the verified bytes for slicing as well as validation. Cache one
/// document at a time to keep multi-book imports bounded by the largest source.
pub(super) struct HydrationSourceText<'a> {
    documents: BTreeMap<&'a str, &'a ImportSourceDocument>,
    segments: BTreeMap<&'a str, &'a ImportSegment>,
    cached_document: Option<(&'a str, String)>,
    dependencies: BTreeMap<String, String>,
}

impl<'a> HydrationSourceText<'a> {
    pub(super) fn new(
        documents: &'a [ImportSourceDocument],
        segments: &'a [ImportSegment],
    ) -> Self {
        Self {
            documents: documents
                .iter()
                .map(|document| (document.id.as_str(), document))
                .collect(),
            segments: segments
                .iter()
                .map(|segment| (segment.id.as_str(), segment))
                .collect(),
            cached_document: None,
            dependencies: BTreeMap::new(),
        }
    }

    pub(super) fn into_dependencies(self) -> BTreeMap<String, String> {
        self.dependencies
    }

    pub(super) fn segment_text(&mut self, id: &str) -> Result<&str> {
        let segment = self
            .segments
            .get(id)
            .context("hydration segment not found")?;
        let document_id = segment.source_document_id.as_str();
        if self
            .cached_document
            .as_ref()
            .is_none_or(|(id, _)| *id != document_id)
        {
            let document = self
                .documents
                .get(document_id)
                .context("source document missing for hydration segment")?;
            let text = read_verified_document(
                &document.id,
                &document.normalized_text_ref,
                &document.normalized_sha256,
            )?;
            self.dependencies
                .insert(document.id.clone(), document.normalized_sha256.clone());
            self.cached_document = Some((document.id.as_str(), text));
        }
        let start = segment.start_offset.max(0) as usize;
        let end = segment.end_offset.max(segment.start_offset) as usize;
        self.cached_document
            .as_ref()
            .and_then(|(_, text)| text.get(start..end))
            .context("segment offsets fell outside normalized source text")
    }
}

/// Match the verified files to the same SQLite references before publishing.
#[derive(PartialEq, Eq)]
pub(super) struct HydrationSourceFile {
    document_id: String,
    text_ref: String,
    sha256: String,
}

impl HydrationSourceFile {
    pub(super) fn for_dependencies(
        documents: &[ImportSourceDocument],
        dependencies: &BTreeMap<String, String>,
    ) -> Result<Vec<Self>> {
        dependencies
            .iter()
            .map(|(id, hash)| {
                let document = documents
                    .iter()
                    .find(|document| &document.id == id)
                    .context("hydration source document no longer exists; start a new import")?;
                anyhow::ensure!(
                    &document.normalized_sha256 == hash,
                    "hydration source document revision changed; start a new import"
                );
                Ok(Self {
                    document_id: id.clone(),
                    text_ref: document.normalized_text_ref.clone(),
                    sha256: hash.clone(),
                })
            })
            .collect()
    }

    pub(super) async fn verify(files: Vec<Self>) -> Result<Vec<Self>> {
        if files.is_empty() {
            return Ok(files);
        }
        tokio::task::spawn_blocking(move || {
            for file in &files {
                read_verified_document(&file.document_id, &file.text_ref, &file.sha256)?;
            }
            Ok(files)
        })
        .await?
    }
}

fn read_verified_document(id: &str, text_ref: &str, sha256: &str) -> Result<String> {
    let text = std::fs::read_to_string(text_ref)
        .with_context(|| format!("failed to read normalized text {text_ref}"))?;
    anyhow::ensure!(
        sha256_hex(text.as_bytes()) == sha256,
        "normalized source digest changed for {id}; restore the original source or start a new import"
    );
    Ok(text)
}
