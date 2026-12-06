use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

use crate::models::ContentRating;

/// Category of a curated prose voice anchor for scene drafting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceAnchorKind {
    /// Excerpt demonstrating the overall narrator cadence, interiority, and narrative distance.
    NarratorVoice,
    /// Excerpt showing how a specific character speaks, spars, or interrupts in dialogue.
    CharacterDialogue,
    /// Excerpt capturing kinetic action pacing, combat rhythm, or physical causality.
    ActionRhythm,
    /// Excerpt anchoring romantic tension, banter, or explicit physical chemistry in character voice.
    IntimacyChemistry,
    /// Excerpt modeling in-world LitRPG or system-interface voice and formatting.
    SystemVoice,
    /// Negative prose example illustrating phrasing, cadence, or habits to avoid repeating.
    AntiExample,
}

impl VoiceAnchorKind {
    /// Canonical lowercase storage string for this anchor category.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NarratorVoice => "narrator_voice",
            Self::CharacterDialogue => "character_dialogue",
            Self::ActionRhythm => "action_rhythm",
            Self::IntimacyChemistry => "intimacy_chemistry",
            Self::SystemVoice => "system_voice",
            Self::AntiExample => "anti_example",
        }
    }
}

impl FromStr for VoiceAnchorKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "narrator_voice" => Ok(Self::NarratorVoice),
            "character_dialogue" => Ok(Self::CharacterDialogue),
            "action_rhythm" => Ok(Self::ActionRhythm),
            "intimacy_chemistry" => Ok(Self::IntimacyChemistry),
            "system_voice" => Ok(Self::SystemVoice),
            "anti_example" => Ok(Self::AntiExample),
            other => Err(format!("unsupported voice anchor kind '{other}'")),
        }
    }
}

/// Curated prose exemplar or anti-example bound to a project branch and content rating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VoiceAnchor {
    /// Unique identifier for this voice anchor (`voice_anchor:<ulid>`).
    pub id: String,
    /// Owning project identifier.
    pub project_id: String,
    /// Branch identifier where this anchor record lives.
    pub branch_id: String,
    /// Functional category describing what aspect of prose voice this anchor models.
    pub kind: VoiceAnchorKind,
    /// Associated character identifier when modeling a specific speaker's dialogue or voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    /// Source scene identifier where the excerpt originated, if drawn from an existing draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    /// Minimum content-rating clearance required before sending this excerpt to a drafting route.
    pub content_rating: ContentRating,
    /// Curated prose excerpt used as a few-shot voice anchor or negative boundary.
    pub excerpt: String,
    /// Brief author direction explaining what to emulate or avoid from this excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// SHA-256 hex digest of the trimmed excerpt text for provenance and packet binding.
    pub source_sha256: String,
    /// Whether this anchor is prioritized first during scene context selection.
    pub pinned: bool,
    /// Whether this anchor has been retired from active drafting selection.
    pub archived: bool,
    /// UTC timestamp when the anchor was created.
    pub created_at: DateTime<Utc>,
    /// UTC timestamp when the anchor was last updated.
    pub updated_at: DateTime<Utc>,
}

/// Create or update a curated voice anchor for a project branch.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SaveVoiceAnchorInput {
    /// Target project identifier.
    pub project_id: String,
    /// Target branch identifier; defaults to the project's active branch when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    /// Existing anchor identifier to update, pin, or archive; omit to create a new anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_id: Option<String>,
    /// Functional category for the anchor (required when creating a new anchor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<VoiceAnchorKind>,
    /// Optional character identifier when anchoring character-specific dialogue or chemistry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    /// Optional source scene identifier where the excerpt was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    /// Content rating of the excerpt (`general`, `teen`, `mature`, or `explicit`); defaults to `general` on create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_rating: Option<ContentRating>,
    /// Prose excerpt to store (required on create; trimmed length between 1 and 2000 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// Author note clarifying why this excerpt works or what anti-pattern to avoid (up to 500 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Pin this anchor so scene context always prioritizes it when rating-cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Archive or unarchive this anchor without deleting its history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
}

/// Result returned after saving or updating a curated voice anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SaveVoiceAnchorOutput {
    /// Persisted voice anchor record after the write completes.
    pub anchor: VoiceAnchor,
    /// True when a new anchor was created; false when an existing anchor was updated.
    pub created: bool,
}

/// Filter parameters for listing curated voice anchors visible on a branch.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListVoiceAnchorsInput {
    /// Target project identifier.
    pub project_id: String,
    /// Branch identifier to inspect; defaults to the project's active branch when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    /// Restrict results to one voice anchor category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<VoiceAnchorKind>,
    /// Restrict results to anchors linked to a specific character identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    /// Exclude anchors rated strictly above this content rating ceiling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rating: Option<ContentRating>,
    /// Include archived anchors in the returned list; defaults to false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_archived: Option<bool>,
}

/// Curated voice anchors visible on the resolved project branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListVoiceAnchorsOutput {
    /// Resolved branch identifier used for lineage lookup.
    pub branch_id: String,
    /// Ordered list of matching voice anchors.
    pub anchors: Vec<VoiceAnchor>,
}
