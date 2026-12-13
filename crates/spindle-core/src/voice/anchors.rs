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
    /// Branch ID. Defaults to the project's active branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    /// Anchor ID. Omit to upsert by kind, character and excerpt within the branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_id: Option<String>,
    /// Anchor category, required on create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<VoiceAnchorKind>,
    /// Character ID for character-specific dialogue or chemistry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    /// Source scene ID for the excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    /// Excerpt rating, ignoring case. Defaults to `general` on create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::models::ContentRatingInput>")]
    pub content_rating: Option<ContentRating>,
    /// Excerpt required on create (1-2000 characters after trimming).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// Why the excerpt works or the anti-pattern to avoid (500 characters max).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Prioritize this anchor in scene context when rating permits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// Archive or restore while retaining history.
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
    /// Branch ID. Defaults to the project's active branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_id: Option<String>,
    /// Filter by one anchor category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<VoiceAnchorKind>,
    /// Filter by linked character ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_id: Option<String>,
    /// Exclude anchors above this rating, ignoring case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<crate::models::ContentRatingInput>")]
    pub max_rating: Option<ContentRating>,
    /// Include archived anchors. Defaults to false.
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
