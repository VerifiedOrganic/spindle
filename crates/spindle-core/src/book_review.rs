//! Read-only evidence for an author reviewing a particular book revision.

use crate::drafting::BookAdvisoryKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const BOOK_REVIEW_SCHEMA_VERSION: &str = "spindle.book_review.v1";
pub const DEFAULT_BOOK_REVIEW_PAGE_SIZE: usize = 12;
pub const MAX_BOOK_REVIEW_PAGE_SIZE: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrepareBookReviewInput {
    pub project_id: String,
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
    pub source_snapshot_hash: String,
    pub offset: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrepareBookReviewOutput {
    #[serde(default = "book_review_schema_version")]
    pub schema_version: String,
    pub project_id: String,
    pub branch_id: String,
    pub book_number: i32,
    pub source_snapshot_hash: String,
    /// Whole-snapshot totals, repeated on each page.
    #[serde(default)]
    pub coverage: BookReviewCoverage,
    #[serde(default)]
    pub limitations: Vec<String>,
    #[serde(default)]
    pub entries: Vec<BookReviewEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_continuation: Option<BookReviewContinuation>,
}

fn book_review_schema_version() -> String {
    BOOK_REVIEW_SCHEMA_VERSION.to_owned()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BookReviewCoverage {
    pub status: BookReviewCoverageStatus,
    pub chapters: usize,
    pub pacing_points: usize,
    pub promises: usize,
    pub findings: usize,
    pub chapters_without_prose: usize,
    pub planned_slots: usize,
    pub readable_scenes: usize,
    pub missing_slots: usize,
    pub empty_scenes: usize,
    pub unreadable_scenes: usize,
    pub model_read_chapters: usize,
    pub unreviewed_chapters: usize,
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
pub enum BookReviewEntry {
    Chapter(BookReviewChapter),
    Scene(BookReviewScene),
    PacingPoint(BookReviewPacingPoint),
    Promise(BookReviewPromise),
    Finding(BookReviewFinding),
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewChapter {
    pub chapter_number: i32,
    pub source_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub state: BookReviewChapterState,
    pub summary_state: BookReviewSummaryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_excerpt: Option<String>,
    pub reading_state: BookReviewReadingState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_memory_id: Option<String>,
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
    pub chapter_number: i32,
    pub scene_order: i32,
    pub planned: bool,
    pub state: BookReviewSceneState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(default)]
    pub word_count: usize,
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
    pub chapter_number: i32,
    pub intensity: f64,
    pub source_hash: String,
    #[serde(default)]
    pub annotated_scene_count: usize,
    #[serde(default)]
    pub evidence: Vec<BookReviewEvidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewPromise {
    pub promise_id: String,
    pub description: String,
    pub state: BookReviewPromiseState,
    pub source_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
    pub id: String,
    pub advisory_kind: BookAdvisoryKind,
    pub severity: String,
    pub description: String,
    pub source_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_number: Option<i32>,
    #[serde(default = "advisory")]
    pub advisory: bool,
    #[serde(default)]
    pub evidence_total: usize,
    #[serde(default)]
    pub evidence: Vec<BookReviewEvidence>,
}

fn advisory() -> bool {
    true
}

/// One location or record an author can inspect, tied to a snapshot or exact prose.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BookReviewEvidence {
    pub role: BookReviewEvidenceRole,
    pub book_number: i32,
    pub chapter_number: i32,
    pub source_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_byte: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_byte: Option<usize>,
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
