//! Read-only evidence for an author reviewing a particular book revision.

use crate::drafting::BookAdvisoryKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const BOOK_REVIEW_SCHEMA_VERSION: &str = "spindle.book_review.v1";
pub const DEFAULT_BOOK_REVIEW_PAGE_SIZE: usize = 12;
pub const MAX_BOOK_REVIEW_PAGE_SIZE: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrepareBookReviewInput {
    /// Project that owns the book.
    pub project_id: String,
    /// One-based book number.
    pub book_number: i32,
    /// Defaults to the project's active branch.
    #[serde(default)]
    pub branch_id: Option<String>,
    /// Maximum number of entries on the page. A byte budget can reduce it.
    #[serde(default)]
    pub page_size: Option<usize>,
    /// Pass the previous response's continuation to advance within its source.
    #[serde(default)]
    pub continuation: Option<BookReviewContinuation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewContinuation {
    /// Digest of the reviewed inputs. Restart if it changes.
    pub source_snapshot_hash: String,
    /// Index of the next entry, supplied by the previous page.
    pub offset: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrepareBookReviewOutput {
    /// Review format identifier.
    #[serde(default = "book_review_schema_version")]
    pub schema_version: String,
    /// Project that owns the book.
    pub project_id: String,
    /// Branch used for the scan.
    pub branch_id: String,
    /// One-based book number.
    pub book_number: i32,
    /// Digest of the reviewed inputs. Restart if it changes.
    pub source_snapshot_hash: String,
    /// Whole-snapshot totals, repeated on each page.
    #[serde(default)]
    pub coverage: BookReviewCoverage,
    /// Scope and interpretation notes for this scan.
    #[serde(default)]
    pub limitations: Vec<String>,
    /// One page of evidence and advisory findings.
    #[serde(default)]
    pub entries: Vec<BookReviewEntry>,
    /// Pass as continuation. Absent on the final page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_continuation: Option<BookReviewContinuation>,
}

fn book_review_schema_version() -> String {
    BOOK_REVIEW_SCHEMA_VERSION.to_owned()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BookReviewCoverage {
    /// Whether slots or readable prose were found.
    pub status: BookReviewCoverageStatus,
    /// Chapters represented in the scan.
    pub chapters: usize,
    /// Chapters with measured intensity.
    pub pacing_points: usize,
    /// Story promises in scope.
    pub promises: usize,
    /// Advisory observations across all pages.
    pub findings: usize,
    /// Chapters with no saved words.
    pub chapters_without_prose: usize,
    /// Scene positions in the plan.
    pub planned_slots: usize,
    /// Scenes with usable prose.
    pub readable_scenes: usize,
    /// Planned positions without a saved scene.
    pub missing_slots: usize,
    /// Scenes with no words.
    pub empty_scenes: usize,
    /// Nonempty scenes classified as stubs.
    pub unreadable_scenes: usize,
    /// Complete chapters with matching simulated reader evidence.
    pub model_read_chapters: usize,
    /// Readable chapters without a recorded read.
    pub unreviewed_chapters: usize,
    /// Chapters whose recorded read could not be verified.
    pub unknown_reading_chapters: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewCoverageStatus {
    #[default]
    Empty,
    NoReadableProse,
    StructuralScan,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(transform = describe_entry_kind)]
pub enum BookReviewEntry {
    Chapter(BookReviewChapter),
    Scene(BookReviewScene),
    PacingPoint(BookReviewPacingPoint),
    Promise(BookReviewPromise),
    Finding(BookReviewFinding),
}

// The generated tag has a constant value but no field documentation.
fn describe_entry_kind(schema: &mut schemars::Schema) {
    if let Some(variants) = schema
        .get_mut("oneOf")
        .and_then(serde_json::Value::as_array_mut)
    {
        for variant in variants {
            variant["properties"]["kind"]["description"] =
                serde_json::json!("Type of review entry on this page.");
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewChapter {
    /// One-based chapter number.
    pub chapter_number: i32,
    /// Digest of the source for this entry.
    pub source_hash: String,
    /// Chapter record when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    /// Bounded chapter title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Prose availability across this chapter.
    pub state: BookReviewChapterState,
    /// Whether a saved summary exists and can be trusted.
    pub summary_state: BookReviewSummaryState,
    /// Saved chapter summary identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_id: Option<String>,
    /// Bounded summary text for editorial use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_excerpt: Option<String>,
    /// Availability of matching model reading evidence.
    pub reading_state: BookReviewReadingState,
    /// Matching simulated read record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_memory_id: Option<String>,
    /// Digest of the verified reader inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_source_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewChapterState {
    NoProse,
    PartialProse,
    ReadableProse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewSummaryState {
    Missing,
    Stale,
    /// A saved summary exists, but its exact source revision is unavailable.
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewReadingState {
    Unavailable,
    Unreviewed,
    Unknown,
    ModelRead,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewScene {
    /// One-based chapter number.
    pub chapter_number: i32,
    /// Scene position within the chapter.
    pub scene_order: i32,
    /// Whether this position was in the plan.
    pub planned: bool,
    /// Prose availability at this position.
    pub state: BookReviewSceneState,
    /// Saved scene identifier when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    /// SHA-256 of the exact saved UTF-8 prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    /// Saved scene rating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_rating: Option<String>,
    /// Bounded text from the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// Whitespace-delimited words in the saved scene.
    #[serde(default)]
    pub word_count: usize,
    /// Why the prose was excluded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewSceneState {
    Missing,
    Empty,
    Unreadable,
    Readable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewPacingPoint {
    /// One-based chapter number.
    pub chapter_number: i32,
    /// Mean of the included scene intensities.
    pub intensity: f64,
    /// Digest of the source for this entry.
    pub source_hash: String,
    /// Number of scenes contributing to the mean.
    #[serde(default)]
    pub annotated_scene_count: usize,
    /// Bounded list of supporting locations.
    #[serde(default)]
    pub evidence: Vec<BookReviewEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewPromise {
    /// Story promise identifier.
    pub promise_id: String,
    /// Bounded description of the promise.
    pub description: String,
    /// Disposition at the reviewed position.
    pub state: BookReviewPromiseState,
    /// Digest of the source for this entry.
    pub source_hash: String,
    /// Recorded status used in the review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_status: Option<String>,
    /// Context for the reported disposition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Bounded list of supporting locations.
    #[serde(default)]
    pub evidence: Vec<BookReviewEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewPromiseState {
    Upcoming,
    Deferred,
    Resolved,
    Due,
    Unscheduled,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewFinding {
    /// Identifier for this finding.
    pub id: String,
    /// Type of editorial observation.
    pub advisory_kind: BookAdvisoryKind,
    /// Suggested level of attention.
    pub severity: String,
    /// Why the passage merits a second look.
    pub description: String,
    /// Digest of the source for this entry.
    pub source_hash: String,
    /// One-based chapter number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_number: Option<i32>,
    /// True for suggestions that require editorial judgment.
    #[serde(default = "advisory")]
    pub advisory: bool,
    /// Supporting locations before the list was shortened.
    #[serde(default)]
    pub evidence_total: usize,
    /// Bounded list of supporting locations.
    #[serde(default)]
    pub evidence: Vec<BookReviewEvidence>,
}

fn advisory() -> bool {
    true
}

/// One location or record an author can inspect, tied to a snapshot or exact prose.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewEvidence {
    /// How this location supports the observation.
    pub role: BookReviewEvidenceRole,
    /// One-based book number.
    pub book_number: i32,
    /// One-based chapter number.
    pub chapter_number: i32,
    /// Digest of the source for this entry.
    pub source_hash: String,
    /// Chapter record when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    /// Scene position within the chapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_order: Option<i32>,
    /// Saved scene identifier when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    /// Associated source record, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    /// SHA-256 of the exact saved UTF-8 prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    /// Inclusive UTF-8 byte offset in the scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_byte: Option<usize>,
    /// Exclusive UTF-8 byte offset in the scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_byte: Option<usize>,
    /// Bounded text from the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BookReviewEvidenceRole {
    Chapter,
    PacingPoint,
    SceneIntensity,
    Opening,
    Closing,
    Planting,
    PlannedPayoff,
    StatusEvent,
}
