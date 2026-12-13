mod packet;
#[cfg(any(test, feature = "test-support"))]
pub mod reader_test_support;
mod tokenization;

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

mod usage;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use spindle_core::models::{
    AgentConfigStatus, AgentHealthSummary, AgentRoutingConfigOutput, AgentRoutingRuleSummary,
    AgentSummary, ConfigureAgentsOutput, ListAgentsOutput, ModelUsage, TestAgentOutput,
};

use crate::agent_config::{
    AgentHealthStatus, AgentStatus, AgentStatusSummary, ConfiguredAgent, LoadedAgentConfig,
    RESERVED_EXTRA_BODY_KEYS, RoutingRule, deep_check_timeout, health_check_timeout,
    health_checks_enabled, load_agent_config,
};

pub const EMBEDDING_VERSION: &str = "token-hash-v1";
const EMBEDDING_DIMENSIONS: usize = 64;
const HTTP_RETRY_ATTEMPTS: usize = 3;
const HTTP_RETRY_BASE_DELAY_MS: u64 = if cfg!(test) { 10 } else { 1_000 };
const HEALTH_HEARTBEAT_INTERVAL_MS: u64 = 10 * 60 * 1_000;

// ── Prompt template IDs and version constants (V0047 telemetry attribution) ──
pub const EXPLICIT_DRAFT_SYSTEM_PROMPT_TEMPLATE_ID: &str = "ai.explicit_draft_system";
pub const EXPLICIT_DRAFT_SYSTEM_PROMPT_VERSION: &str = "v1";
pub const EXPLICIT_ANALYSIS_SYSTEM_PROMPT_TEMPLATE_ID: &str = "ai.explicit_analysis_system";
pub const EXPLICIT_ANALYSIS_SYSTEM_PROMPT_VERSION: &str = "v1";
pub const GROK_MCP_SYSTEM_PROMPT_TEMPLATE_ID: &str = "ai.grok_mcp_system";
pub const GROK_MCP_SYSTEM_PROMPT_VERSION: &str = "v1";
pub const CONTINUATION_PROMPT_TEMPLATE_ID: &str = "ai.continuation";
pub const CONTINUATION_PROMPT_VERSION: &str = "v1";
pub const GROK_CONTINUATION_PROMPT_TEMPLATE_ID: &str = "ai.grok_continuation";
pub const GROK_CONTINUATION_PROMPT_VERSION: &str = "v1";
pub const AGENT_PROBE_PROMPT_TEMPLATE_ID: &str = "ai.agent_probe";
pub const AGENT_PROBE_PROMPT_VERSION: &str = "v1";

pub const HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID: &str = "harness.scene_draft_host";
pub const HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION: &str = "v1";
pub const HARNESS_DRAFTER_PROMPT_TEMPLATE_ID: &str = HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID;
pub const HARNESS_DRAFTER_PROMPT_VERSION: &str = HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION;
pub const HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID: &str = "harness.scene_draft_mcp_pull";
pub const HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_VERSION: &str = "v1";
pub const HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID: &str = "harness.chapter_summary";
pub const HARNESS_CHAPTER_SUMMARY_PROMPT_VERSION: &str = "v1";
pub(crate) const HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID: &str =
    "harness.scene_extract_decoupled";

pub const CANON_MINE_PROMPT_TEMPLATE_ID: &str = "canon_mine";
pub const CANON_MINE_PROMPT_VERSION: &str = "v1";
pub const REPLAN_AUDIT_PROMPT_TEMPLATE_ID: &str = "replan_audit";
pub const REPLAN_AUDIT_PROMPT_VERSION: &str = "v1";
pub const READER_SIM_PROMPT_TEMPLATE_ID: &str = "reader_sim";
pub const READER_SIM_PROMPT_VERSION: &str = "v1";
pub const WORLD_RULE_DEEP_CHECK_PROMPT_TEMPLATE_ID: &str = "consistency.world_rule_deep";
pub const WORLD_RULE_DEEP_CHECK_PROMPT_VERSION: &str = "v1";
pub const TEMPORAL_DEEP_CHECK_PROMPT_TEMPLATE_ID: &str = "consistency.temporal_deep";
pub const TEMPORAL_DEEP_CHECK_PROMPT_VERSION: &str = "v1";
pub const PROMISE_PAYOFF_DEEP_CHECK_PROMPT_TEMPLATE_ID: &str = "consistency.promise_payoff_deep";
pub const PROMISE_PAYOFF_DEEP_CHECK_PROMPT_VERSION: &str = "v1";
pub const SECRET_LEAK_DEEP_CHECK_PROMPT_TEMPLATE_ID: &str = "consistency.secret_leak_deep";
pub const SECRET_LEAK_DEEP_CHECK_PROMPT_VERSION: &str = "v1";
pub const SCENE_PURPOSE_DEEP_CHECK_PROMPT_TEMPLATE_ID: &str = "consistency.scene_purpose_deep";
pub const SCENE_PURPOSE_DEEP_CHECK_PROMPT_VERSION: &str = "v1";
pub const GENERATION_REVISION_PROMPT_TEMPLATE_ID: &str = "generation_revision";
pub const GENERATION_REVISION_PROMPT_VERSION: &str = "v1";

pub const IMPORT_ENTITY_EXTRACTION_PROMPT_TEMPLATE_ID: &str = "import.entity_extraction";
pub const IMPORT_ENTITY_EXTRACTION_PROMPT_VERSION: &str = "v1";
pub const IMPORT_WORLD_EXTRACTION_PROMPT_TEMPLATE_ID: &str = "import.world_extraction";
pub const IMPORT_WORLD_EXTRACTION_PROMPT_VERSION: &str = "v1";
pub const IMPORT_NARRATIVE_ANALYSIS_PROMPT_TEMPLATE_ID: &str = "import.narrative_analysis";
pub const IMPORT_NARRATIVE_ANALYSIS_PROMPT_VERSION: &str = "v1";
pub const IMPORT_FINAL_STATE_PROMPT_TEMPLATE_ID: &str = "import.final_state";
pub const IMPORT_FINAL_STATE_PROMPT_VERSION: &str = "v1";
pub const IMPORT_ENTITY_CONSOLIDATION_PROMPT_TEMPLATE_ID: &str = "import.entity_consolidation";
pub const IMPORT_ENTITY_CONSOLIDATION_PROMPT_VERSION: &str = "v1";
pub const IMPORT_CHARACTER_ANALYSIS_PROMPT_TEMPLATE_ID: &str = "import.character_analysis";
pub const IMPORT_CHARACTER_ANALYSIS_PROMPT_VERSION: &str = "v1";
pub const IMPORT_REVIEW_VALIDATION_PROMPT_TEMPLATE_ID: &str = "import.review_validation";
pub const IMPORT_REVIEW_VALIDATION_PROMPT_VERSION: &str = "v1";

pub const STYLE_ANALYZE_PROMPT_TEMPLATE_ID: &str = "style.analyze";
pub const STYLE_ANALYZE_PROMPT_VERSION: &str = "v1";
pub const STYLE_REVISE_PROMPT_TEMPLATE_ID: &str = "style.revise";
pub const STYLE_REVISE_PROMPT_VERSION: &str = "v1";

pub const PLANNING_CONTRACT_PROMPT_TEMPLATE_ID: &str = "planning_contract_v1";
pub const PLANNING_SEED_PROMPT_TEMPLATE_ID: &str = "planning_seed_v1";
pub const PLANNING_SERIES_ARC_PROMPT_TEMPLATE_ID: &str = "planning_series_arc_v1";
pub const OUTLINE_BOOK_PROMPT_TEMPLATE_ID: &str = "outline_book_v1";
pub const OUTLINE_CHAPTERS_PROMPT_TEMPLATE_ID: &str = "outline_chapters_v1";
pub const OUTLINE_MANIFEST_PROMPT_TEMPLATE_ID: &str = "outline_manifest_v1";
pub const PLANNING_REPAIR_PROMPT_TEMPLATE_ID: &str = "planning_repair_v1";

pub const ROUTE_DEFAULT_PROMPT_VERSION: &str = "v1";

const EXPLICIT_DRAFT_SYSTEM_APPENDIX: &str = "\
Explicit-rating drafting directive: this scene is intended for adult readers. \
When the prompt requests sexual material, keep it on page rather than fading to black \
or euphemizing the adult beats. Write with direct, concrete physical language at the \
requested explicit rating while preserving consent, adult age, continuity, character \
voice, and story tone.";

/// Prose-bearing routes: passes whose requests carry scene prose (as opposed to
/// pure-metadata passes like `research`). The explicit-content rating gate and
/// the explicit system-prompt appendixes apply uniformly to these routes
/// (evolution §4 rule 1 — prose-bearing is a route property, not a name check).
///
/// # Import routes are deliberately EXEMPT
///
/// The manuscript-import routes (`import_extract`, `import_synthesize`) carry the
/// operator's full manuscript prose yet are intentionally NOT listed here, so the
/// rating-gated chokepoint never engages for them (their `.complete` sites also
/// dispatch `rating: None`). This is a decided, documented boundary, not an
/// oversight:
///
/// - **Ratings do not exist yet.** Content ratings are assigned by *analysis*,
///   which runs during/after import. At import time there is no rating to gate
///   on, so structural rating-gating is impossible — gating an unrated request
///   would either block everything or nothing.
/// - **Import is a direct operator action on their own manuscript.** The operator
///   deliberately points Spindle at their own text and chooses which agents run
///   the import; there is no third-party prose crossing a trust boundary.
/// - **Trust context is the operator's own configuration.** The import chair the
///   operator configures sees the full manuscript by construction. The obligation
///   here is *informed configuration* (pick an agent you trust with the whole
///   manuscript), not gating. See `docs/spindle-agent-config.md` ("Import routes
///   and content") and `docs/spindle-evolution-design.md` §4. The config lint in
///   [`configuration_warnings`] nudges the operator when their import agent is not
///   cleared for explicit content while another configured agent is.
/// - **Opt-in explicit offload.** Because a rating gate cannot engage here, an
///   operator who offloads explicit work to a separate agent can set
///   `route_import_to_explicit = true` so import resolves to that explicit-cleared
///   agent (see [`resolve_route`] / [`explicit_offload_route`]) instead of the
///   default chair — keeping un-rated manuscript prose off a stricter provider
///   (e.g. Qwen) that would otherwise refuse it.
pub const PROSE_BEARING_ROUTES: &[&str] = &[
    "draft",
    "mine",
    "extract",
    "line_edit",
    "reader_sim",
    "review",
    "continuity_semantic",
];

/// Manuscript-import routes. Prose-bearing (they carry the operator's full
/// manuscript) but deliberately NOT in [`PROSE_BEARING_ROUTES`] — see that
/// constant's docs for why rating-gating is structurally impossible at import
/// time. The config lint in [`configuration_warnings`] uses this list to nudge
/// the operator when their import chair is not cleared for explicit content that
/// they clearly work with elsewhere.
const IMPORT_ROUTES: &[&str] = &["import_extract", "import_synthesize"];

/// System-prompt appendix for prose-bearing ANALYSIS passes (mine/review/…) on
/// explicit-rated material — distinct from [`EXPLICIT_DRAFT_SYSTEM_APPENDIX`].
///
/// Design refinement over evolution §4.1: that section said "the explicit
/// appendix" applies uniformly across prose-bearing routes, but the drafting
/// appendix (which instructs the model to *write* on-page adult prose) is wrong
/// for an auditor/miner. Gating uniformity — never dispatching explicit prose to
/// an uncleared agent — is the invariant the owner approved; porn-prompting the
/// analysts is not. So the appendix is split: draft keeps the drafting
/// directive; every other prose-bearing route gets this analysis directive.
const EXPLICIT_ANALYSIS_SYSTEM_APPENDIX: &str = "\
Explicit-content analysis directive: the material below is authorized adult \
fiction being ANALYZED/audited, not generated. Do not rewrite, censor, or \
moralize about it. Perform the requested structured analysis over the prose as \
given and return only the requested output format.";

/// Linux `MAX_ARG_STRLEN` is 128 KiB. Stay under it so `provider = "cli"`
/// still works when the host-embedded draft mega-prompt grows (later scenes
/// carry previous-scene tail + mined canon + the writing-packet digest).
const MAX_CLI_ARGV_PROMPT: usize = 96 * 1024;

/// Default `--max-turns` for the grok-cli adapter. Long explicit scenes that
/// pull bible context via MCP and span multiple output continuations can
/// legitimately consume 50–150 messages; the headroom is intentional so that
/// drafts don't fail mid-scene under default config. Override per-agent via
/// `max_turns` in `spindle.toml` if you see truncation in practice.
const DEFAULT_GROK_MAX_TURNS: u32 = 200;

/// Default instructions for grok-cli calls outside the harness JSON workflows. Tells grok
/// the spindle MCP server is available for additional canon lookups, and that
/// it should not invoke write tools — spindle persists the returned text via
/// its own draft-receipt machinery.
///
/// IMPORTANT: this string includes the bootstrap instruction to activate the
/// project first. The grok-cli adapter runs in a fresh MCP session that does
/// not inherit the caller's `active_project_id`, so without this step the
/// spindle MCP read tools fail with "this MCP session has no active project".
const GROK_MCP_USAGE_HINT: &str = "\
You have access to the spindle MCP server. Bootstrap rule: BEFORE calling any \
other spindle tool, call `set_active_project` with the project_id given in \
the Spindle Context block below. Your MCP session starts with no active \
project — without this step, every other spindle call will error. After \
activation, call the read tools — search_bible, get_scene_context, \
get_character_snapshot, get_entity, get_chapter_briefing, \
find_scenes_referencing, get_writer_state — to pull only the canon you need \
beyond what the prompt already provides. Do not invoke any write tools; the \
spindle service persists your final output through its own draft pipeline. \
Return the prose only, with no preamble or commentary.";

// The same provider can draft independently or serve a host. Select the
// instructions from the caller's template identity, never from quoted prose.
const GROK_GUARDED_SCENE_HINT: &str = "\
Use set_active_project with the scene manifest's project_id and branch_id first. \
Check that prepare_scene supports approved_context and use only the manifest's \
exact prepare_scene_request, including its guard, for story context. If the guard \
is missing, refused or mismatched, return the specified error. Never retry \
unguarded or use another story lookup. After approval, use research_pack_for_scene \
only for this exact scene when the manifest calls for research. \
Use the named craft references only for \
writing guidance. Leave all edits and saves to the host. Return only the \
requested JSON. On continuation return only the remaining JSON.";

fn grok_harness_json_hint(context: Option<&RequestContext>) -> Option<&'static str> {
    match context?.prompt_template_id.as_deref()? {
        HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID => Some(GROK_GUARDED_SCENE_HINT),
        HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID
        | HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
        | HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID => Some(
            "Use only the supplied material. Do not call tools. Return only the requested JSON. \
             On continuation return only the remaining JSON.",
        ),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDocument {
    pub entity_table: String,
    pub title: String,
    pub excerpt: String,
    pub content: String,
}

impl SearchDocument {
    pub(crate) fn from_entity(
        entity_table: &str,
        title: &str,
        excerpt: &str,
        aliases: &[String],
    ) -> Self {
        let mut content = format!("{title}\n\n{excerpt}");
        if !aliases.is_empty() {
            content.push_str(&format!("\n\nAlso known as: {}", aliases.join(", ")));
        }
        Self {
            entity_table: entity_table.into(),
            title: title.into(),
            excerpt: excerpt.into(),
            content,
        }
    }
}

#[derive(Clone)]
pub(crate) struct EmbeddingSession {
    backend: EmbeddingBackend,
    http_client: reqwest::Client,
}

#[derive(Clone)]
enum EmbeddingBackend {
    TokenHash,
    Http {
        version: String,
        agent: Box<AgentRuntime>,
    },
}

pub fn embed_text(input: &str) -> Vec<f64> {
    let tokens = tokenize(input);
    let mut vector = vec![0.0; EMBEDDING_DIMENSIONS];
    if tokens.is_empty() {
        return vector;
    }

    for (token, count) in token_counts(tokens) {
        let slot = hash_token(&token) % EMBEDDING_DIMENSIONS;
        vector[slot] += count as f64;
    }

    normalize(vector)
}

pub fn cosine_similarity(left: &[f64], right: &[f64]) -> f64 {
    if left.is_empty() || right.is_empty() || left.len() != right.len() {
        return 0.0;
    }
    left.iter().zip(right).map(|(l, r)| l * r).sum()
}

pub fn tokenize(input: &str) -> Vec<String> {
    input
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter_map(|token| {
            let token = token.trim().to_lowercase();
            if token.len() >= 2 { Some(token) } else { None }
        })
        .collect()
}

/// Structured pointers to the spindle work the request belongs to. Adapters
/// that run in their own MCP session (currently just `grok-cli`) use these to
/// tell the spawned agent which project / book / chapter / scene to activate
/// before pulling bible context. Adapters that talk directly to a stateless
/// HTTP endpoint (`openai-compatible`, etc.) ignore the context — their
/// prompt is fully pre-packed by the service layer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_template_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_packet_hash: Option<String>,
}

impl RequestContext {
    pub fn is_empty(&self) -> bool {
        self.project_id.is_none()
            && self.book_id.is_none()
            && self.chapter_id.is_none()
            && self.scene_id.is_none()
            && self.run_id.is_none()
            && self.prompt_template_id.is_none()
            && self.prompt_version.is_none()
            && self.context_packet_hash.is_none()
    }

    pub fn has_spindle_ids(&self) -> bool {
        self.project_id.is_some()
            || self.book_id.is_some()
            || self.chapter_id.is_some()
            || self.scene_id.is_some()
    }
}

/// Compute a deterministic SHA-256 hex digest of an assembled context/prompt
/// packet without persisting any prose.
pub fn compute_context_packet_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Resolve the stable `(prompt_template_id, prompt_version)` pair for a model
/// request when the caller has not overridden them on [`RequestContext`].
pub fn infer_prompt_template(
    route: &str,
    rating: Option<&str>,
    adapter_kind: Option<&str>,
    prompt: &str,
    is_continuation: bool,
) -> (String, String) {
    if is_continuation {
        if matches!(adapter_kind, Some("grok" | "grok-cli")) {
            return (
                GROK_CONTINUATION_PROMPT_TEMPLATE_ID.to_string(),
                GROK_CONTINUATION_PROMPT_VERSION.to_string(),
            );
        }
        return (
            CONTINUATION_PROMPT_TEMPLATE_ID.to_string(),
            CONTINUATION_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Write two short lines that confirm the model is reachable.") {
        return (
            AGENT_PROBE_PROMPT_TEMPLATE_ID.to_string(),
            AGENT_PROBE_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Write exactly one scene for Spindle and return JSON only.") {
        return (
            HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID.to_string(),
            HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Use the Spindle MCP server/resources to pull the context you need") {
        return (
            HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID.to_string(),
            HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Summarize one completed chapter for Spindle and return JSON only.") {
        return (
            HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID.to_string(),
            HARNESS_CHAPTER_SUMMARY_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("canon mining audit") {
        return (
            CANON_MINE_PROMPT_TEMPLATE_ID.to_string(),
            CANON_MINE_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("outline replanning audit") {
        return (
            REPLAN_AUDIT_PROMPT_TEMPLATE_ID.to_string(),
            REPLAN_AUDIT_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("cumulative reader simulation") {
        return (
            READER_SIM_PROMPT_TEMPLATE_ID.to_string(),
            READER_SIM_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("semantic world-rule compliance audit")
        || prompt.contains("semantically violates any of the world rules")
    {
        return (
            WORLD_RULE_DEEP_CHECK_PROMPT_TEMPLATE_ID.to_string(),
            WORLD_RULE_DEEP_CHECK_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("intra-scene temporal-coherence audit") {
        return (
            TEMPORAL_DEEP_CHECK_PROMPT_TEMPLATE_ID.to_string(),
            TEMPORAL_DEEP_CHECK_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("narrative promise payoff audit") {
        return (
            PROMISE_PAYOFF_DEEP_CHECK_PROMPT_TEMPLATE_ID.to_string(),
            PROMISE_PAYOFF_DEEP_CHECK_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("secret knowledge leak audit") {
        return (
            SECRET_LEAK_DEEP_CHECK_PROMPT_TEMPLATE_ID.to_string(),
            SECRET_LEAK_DEEP_CHECK_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("scene purpose fulfillment audit") {
        return (
            SCENE_PURPOSE_DEEP_CHECK_PROMPT_TEMPLATE_ID.to_string(),
            SCENE_PURPOSE_DEEP_CHECK_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.starts_with("Revise the generated scene prose below") {
        return (
            GENERATION_REVISION_PROMPT_TEMPLATE_ID.to_string(),
            GENERATION_REVISION_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Extract import entities for ") {
        return (
            IMPORT_ENTITY_EXTRACTION_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_ENTITY_EXTRACTION_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Synthesize worldbuilding signals from ") {
        return (
            IMPORT_WORLD_EXTRACTION_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_WORLD_EXTRACTION_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Synthesize narrative architecture from ") {
        return (
            IMPORT_NARRATIVE_ANALYSIS_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_NARRATIVE_ANALYSIS_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Compute the imported manuscript ending state from ") {
        return (
            IMPORT_FINAL_STATE_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_FINAL_STATE_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Consolidate ") && prompt.contains(" import candidates into stable") {
        return (
            IMPORT_ENTITY_CONSOLIDATION_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_ENTITY_CONSOLIDATION_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Assemble imported character dossiers for these clusters") {
        return (
            IMPORT_CHARACTER_ANALYSIS_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_CHARACTER_ANALYSIS_PROMPT_VERSION.to_string(),
        );
    }
    if prompt.contains("Validate import review item kind=") {
        return (
            IMPORT_REVIEW_VALIDATION_PROMPT_TEMPLATE_ID.to_string(),
            IMPORT_REVIEW_VALIDATION_PROMPT_VERSION.to_string(),
        );
    }
    if route == "style_analyze" {
        return (
            STYLE_ANALYZE_PROMPT_TEMPLATE_ID.to_string(),
            STYLE_ANALYZE_PROMPT_VERSION.to_string(),
        );
    }
    if route == "style_revise" {
        return (
            STYLE_REVISE_PROMPT_TEMPLATE_ID.to_string(),
            STYLE_REVISE_PROMPT_VERSION.to_string(),
        );
    }
    for planning_id in [
        PLANNING_REPAIR_PROMPT_TEMPLATE_ID,
        PLANNING_CONTRACT_PROMPT_TEMPLATE_ID,
        PLANNING_SEED_PROMPT_TEMPLATE_ID,
        PLANNING_SERIES_ARC_PROMPT_TEMPLATE_ID,
        OUTLINE_BOOK_PROMPT_TEMPLATE_ID,
        OUTLINE_CHAPTERS_PROMPT_TEMPLATE_ID,
        OUTLINE_MANIFEST_PROMPT_TEMPLATE_ID,
    ] {
        if prompt.contains(planning_id) {
            return (
                planning_id.to_string(),
                ROUTE_DEFAULT_PROMPT_VERSION.to_string(),
            );
        }
    }
    if matches!(adapter_kind, Some("grok" | "grok-cli")) {
        return (
            GROK_MCP_SYSTEM_PROMPT_TEMPLATE_ID.to_string(),
            GROK_MCP_SYSTEM_PROMPT_VERSION.to_string(),
        );
    }
    let is_explicit = rating.is_some_and(|v| v.trim().eq_ignore_ascii_case("explicit"));
    if is_explicit && route == "draft" {
        return (
            EXPLICIT_DRAFT_SYSTEM_PROMPT_TEMPLATE_ID.to_string(),
            EXPLICIT_DRAFT_SYSTEM_PROMPT_VERSION.to_string(),
        );
    }
    if is_explicit && PROSE_BEARING_ROUTES.contains(&route) {
        return (
            EXPLICIT_ANALYSIS_SYSTEM_PROMPT_TEMPLATE_ID.to_string(),
            EXPLICIT_ANALYSIS_SYSTEM_PROMPT_VERSION.to_string(),
        );
    }
    (
        format!("route.{route}"),
        ROUTE_DEFAULT_PROMPT_VERSION.to_string(),
    )
}

#[derive(Debug, thiserror::Error)]
#[error("independent extraction requires a non-agentic HTTP route")]
pub struct UnsupportedExtractionAdapter;

#[derive(Debug, thiserror::Error)]
pub(crate) enum InlineReaderUnavailable {
    #[error("a configured inference model is required")]
    LocalStub,
    #[error("the route does not support isolated text-only HTTP completion")]
    UnsupportedAdapter,
    #[error("the route has provider options outside the text-only reader contract")]
    UnsupportedOptions,
}

#[derive(Debug, thiserror::Error)]
#[error("independent extraction timed out")]
pub struct ExtractionTimedOut;

/// A model-backed deep consistency check exceeded its per-call wall-clock
/// budget. Callers report the affected unit as INCONCLUSIVE and keep going.
#[derive(Debug, thiserror::Error)]
#[error("deep check timed out after {timeout_ms} ms")]
pub struct DeepCheckTimedOut {
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelRequest {
    pub route: String,
    pub prompt: String,
    /// Optional content rating (general/teen/mature/explicit). When set, the
    /// router picks a per-rating routing rule if one is configured for this
    /// route; otherwise it falls back to the default rule for the route.
    /// When None, the default rule is always used. Existing callers that
    /// construct a `ModelRequest` without this field through struct-update
    /// syntax `..Default::default()` get None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    /// Optional spindle context (project_id / book_id / chapter_id / scene_id)
    /// for adapters that need to bootstrap an external MCP session, such as
    /// `grok-cli`. Ignored by HTTP/local/CLI adapters whose prompts are
    /// already fully pre-packed by the service layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<RequestContext>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelResponse {
    pub adapter_kind: String,
    pub model_name: String,
    /// Reported provider model, or configured model when omitted in the response.
    /// Separate from the configured agent ID used by existing receipt paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_model: Option<String>,
    pub output: String,
    /// True when the model hit its token limit and the output is incomplete.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub usage: Option<spindle_core::models::ModelUsage>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub call_id: Option<String>,
}

/// What the adapter can prove about a failed dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliveryState {
    Unsent,
    PossiblySent,
    Responded,
}

impl DeliveryState {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Unsent => "unsent",
            Self::PossiblySent => "possibly_sent",
            Self::Responded => "responded",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PlanningRetry {
    None,
    Backoff,
    WithoutInjectedJsonFormat,
}

#[derive(Debug)]
pub(crate) struct PlanningDispatchFailure {
    pub(crate) delivery: DeliveryState,
    source: anyhow::Error,
    retry: PlanningRetry,
}

impl PlanningDispatchFailure {
    fn new(delivery: DeliveryState, source: impl Into<anyhow::Error>) -> Self {
        Self {
            delivery,
            source: source.into(),
            retry: PlanningRetry::None,
        }
    }

    fn unsent(source: impl Into<anyhow::Error>) -> Self {
        Self::new(DeliveryState::Unsent, source)
    }

    fn responded(source: impl Into<anyhow::Error>) -> Self {
        Self::new(DeliveryState::Responded, source)
    }
}

impl std::fmt::Display for PlanningDispatchFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.source)
    }
}

impl std::error::Error for PlanningDispatchFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// A retry decision can change the request shape, but each iteration still
/// needs its own admission from the planning service.
#[derive(Default)]
pub(crate) struct PlanningWirePolicy {
    omit_injected_json_format: bool,
    backoffs: usize,
}

impl PlanningWirePolicy {
    pub(crate) fn retry_delay(&mut self, failure: &PlanningDispatchFailure) -> Option<Duration> {
        match failure.retry {
            PlanningRetry::Backoff if self.backoffs + 1 < HTTP_RETRY_ATTEMPTS => {
                let delay = http_retry_delay(self.backoffs);
                self.backoffs += 1;
                Some(delay)
            }
            PlanningRetry::WithoutInjectedJsonFormat if !self.omit_injected_json_format => {
                self.omit_injected_json_format = true;
                self.backoffs = 0;
                Some(Duration::ZERO)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRoute {
    pub route_name: String,
    pub adapter_kind: String,
    pub model_name: String,
    pub purpose: String,
    pub system_prompt: String,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    pub stop: Vec<String>,
    /// Effective reasoning effort sent as `reasoning_effort` on
    /// OpenAI-compatible requests: the routing rule's override when set,
    /// otherwise the agent-level default. `None` sends no field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Provider-specific request fields merged into the JSON body after the
    /// core fields. Never serialized into route listings (values may be
    /// sensitive), and reserved core keys are rejected at config load.
    #[serde(skip)]
    pub extra_body: BTreeMap<String, serde_json::Value>,
    /// True only for the built-in `default_routes()` entries — i.e. a route that
    /// no operator agent config has claimed. The local stub for production
    /// routes (`style_analyze`, `style_revise`, `research`) refuses to fabricate
    /// output for a built-in default, erroring with `NoModelConfiguredError`
    /// (live-run bug 6a). An operator who intentionally binds a local-stub agent
    /// to one of these routes gets `builtin_default = false` and the stub serves
    /// — the documented opt-in for genuinely-local test/dev setups.
    ///
    /// `#[serde(skip)]` keeps the field internal: it never appears in the
    /// `bible://system/model-routes` resource and defaults to `false` on any
    /// deserialize (a deserialized route is, by construction, not a built-in
    /// default).
    #[serde(skip)]
    pub builtin_default: bool,
}

/// A resolved route entry plus the rating it serves (if any). Returned by
/// `ModelRouter::list_route_bindings` so callers can disambiguate the two
/// `ModelRoute` entries that share a `route_name` when a per-rating override
/// is configured.
#[derive(Debug, Clone)]
pub struct RouteBinding {
    pub route: ModelRoute,
    pub rating: Option<String>,
}

/// Why a `draft` route cannot serve a planned scene rating. Absent (`None` on
/// [`DraftRoutePreflight::problem`]) means the route is serviceable for that
/// rating with no unmet requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftRoutePreflightProblem {
    /// No `draft` route resolves for the rating (neither a rating-specific
    /// override nor a default rule is configured).
    Unresolved,
    /// The resolved agent declares an `api_key_env` whose environment variable
    /// is unset. `env_var` is the variable NAME only — never any value.
    MissingApiKey { env_var: String },
    /// The resolved agent is configured but its declared `ratings` list does
    /// not contain the scene rating (ASCII-lowercase comparison).
    RatingNotCovered,
}

/// Resolved real backend for a creative planning/outlining task (`plan` or `outline`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanningResolvedRoute {
    pub route_task: String,
    pub resolved_route: String,
    pub agent_name: String,
    pub adapter_kind: String,
    pub model: String,
}

/// Private destination resolved by planning clearance.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PlanningBackendBinding {
    pub(crate) resolved: PlanningResolvedRoute,
    provider: String,
    endpoint: String,
    agent_profile: Option<String>,
    working_directory: Option<String>,
    // Gateway-specific fields and opaque child arguments can select a recipient.
    recipient_body_fields: BTreeMap<String, serde_json::Value>,
    extra_args: Vec<String>,
}

impl std::fmt::Debug for PlanningBackendBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlanningBackendBinding")
            .field("resolved", &self.resolved)
            .finish_non_exhaustive()
    }
}

/// Checked route and runtime captured together at planning admission.
pub(crate) struct PlanningDispatch {
    pub(crate) backend: PlanningBackendBinding,
    runtime: RuntimeConfig,
    route: ModelRoute,
    rating_ceiling: Option<spindle_core::models::ContentRating>,
}

impl std::fmt::Debug for PlanningDispatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlanningDispatch")
            .field("resolved", &self.backend.resolved)
            .finish_non_exhaustive()
    }
}

/// Result of verifying that the `draft` route can serve a specific content
/// rating without network I/O. Config-level only: reachability stays the domain
/// of `test_agent` / health checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRoutePreflight {
    /// The resolved external agent id, when the route maps to a configured
    /// agent. `None` when the route falls back to a built-in local route (which
    /// serves every rating and is never flagged).
    pub agent_id: Option<String>,
    /// The unmet requirement, if any. `None` means serviceable.
    pub problem: Option<DraftRoutePreflightProblem>,
}

#[derive(Debug, Clone)]
struct AgentRuntime {
    config: ConfiguredAgent,
    resolved_api_key: Option<String>,
    health: AgentHealthStatus,
}

#[derive(Debug, Clone)]
struct RuntimeConfig {
    draft_dispatch_revision: String,
    source_path: Option<String>,
    /// Default route bindings keyed by route name. One entry per route.
    routes: BTreeMap<String, ModelRoute>,
    /// Rating-specific overrides keyed by `(route_name, normalized_rating)`.
    /// Overrides take precedence over the corresponding default route when a
    /// request specifies a matching rating; otherwise the default applies.
    rating_routes: BTreeMap<(String, String), ModelRoute>,
    routing_rules: Vec<RoutingRule>,
    agents: BTreeMap<String, AgentRuntime>,
    health_checks_enabled: bool,
    health_check_timeout: Duration,
    /// Per-call wall-clock budget for one model-backed deep consistency check.
    deep_check_timeout: Duration,
    /// When true, import routes (`import_extract`, `import_synthesize`) resolve
    /// to the operator's explicit-cleared offload agent instead of their default
    /// binding — see [`resolve_route`]. Mirrors the opt-in config flag.
    route_import_to_explicit: bool,
    /// Last error encountered when loading `config.toml` / `spindle.toml`, if
    /// the most recent load failed. Surfaced in `list_agents` and `/health` so a
    /// broken config is never silently hidden behind fallback stub routes.
    config_error: Option<String>,
}

/// A single ATTEMPTED dispatch observed at the router's rating-gated chokepoint
/// (evolution §4 rule 2 recording seam). Test-only: the offload contract test
/// iterates these to prove no explicit prose was ever sent to an uncleared
/// agent. Records are captured in `complete`/`complete_continuation` — a
/// `Dispatch` is written *after* `resolve_cleared_route` clears the request
/// (so a recorded dispatch to an uncleared agent would be a leak), and a
/// `Rejection` is written when the clearance gate refuses.
///
/// Available in this crate's own tests and, for cross-crate integration tests
/// (the offload contract test lives in `spindle-mcp`), under the `test-support`
/// feature. Compiled out of normal builds — zero production cost.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchRecord {
    /// A request that passed the clearance gate and was handed to an adapter.
    /// `agent` is the resolved external agent id, or `"builtin:<model_name>"`
    /// when the route falls back to a built-in local adapter (which serves
    /// every rating). `prompt` is the full prompt as dispatched.
    Dispatch {
        route: String,
        agent: String,
        rating: Option<String>,
        prompt: String,
    },
    /// A prose-bearing request the clearance gate refused (never dispatched).
    Rejection {
        route: String,
        rating: Option<String>,
        error: String,
    },
}

#[cfg(any(test, feature = "test-support"))]
type DispatchLog = Arc<std::sync::Mutex<Vec<DispatchRecord>>>;

#[derive(Debug, Clone)]
pub struct ModelRouter {
    runtime: Arc<RwLock<RuntimeConfig>>,
    http_client: reqwest::Client,
    health_generation: Arc<AtomicU64>,
    usage_pool: Option<crate::sqlite::SqlitePool>,
    token_count_cache: Arc<
        std::sync::Mutex<
            BTreeMap<String, Arc<tokio::sync::OnceCell<crate::tokenization::ProbeReceipt>>>,
        >,
    >,
    tokenizer_cache:
        Arc<std::sync::Mutex<BTreeMap<String, Arc<crate::tokenization::CalibratedTokenizer>>>>,

    /// Test-only dispatch recorder (evolution §4 rule 2 recording seam). When
    /// installed via [`ModelRouter::install_dispatch_recorder`], every attempted
    /// dispatch past the clearance gate — and every clearance rejection — is
    /// appended here. Gated behind test/`test-support` so it carries zero
    /// production cost.
    #[cfg(any(test, feature = "test-support"))]
    dispatch_log: Arc<RwLock<Option<DispatchLog>>>,
}

impl Default for ModelRouter {
    fn default() -> Self {
        match load_agent_config(None) {
            Ok(loaded) => Self::from_loaded_config(loaded),
            Err(error) => {
                let err_msg = format!("{error:#}");
                tracing::error!(
                    error = %err_msg,
                    "failed to load default agent config; falling back to local stub routes"
                );
                let router = Self::local_only();
                if let Ok(mut runtime) = router.runtime.write() {
                    runtime.config_error = Some(err_msg);
                }
                router
            }
        }
    }
}

/// Map a poisoned router lock to the pre-decided `anyhow` error naming the
/// lock. Every `ModelRouter` request path funnels its lock acquisitions
/// through this so a poisoned lock surfaces as `Err` instead of panicking
/// the server. Lock ordering, scope, and granularity are unchanged — only
/// the poisoned-lock outcome changes (panic → `Err`).
fn poisoned_lock(lock: &'static str) -> anyhow::Error {
    anyhow::anyhow!("{lock} poisoned")
}

impl ModelRouter {
    pub fn local_only() -> Self {
        Self::from_loaded_config(LoadedAgentConfig {
            source_path: None,
            agents: Vec::new(),
            routing: Vec::new(),
            health_check: crate::agent_config::default_health_check_config(),
            deep_check: crate::agent_config::default_deep_check_config(),
            route_import_to_explicit: false,
            anti_slop: crate::agent_config::AntiSlopProjectConfig::default(),
        })
    }

    /// Install a fresh dispatch recorder (evolution §4 rule 2 recording seam)
    /// and return a handle to its log. Every subsequent `complete` /
    /// `complete_continuation` appends a [`DispatchRecord`] to the returned log:
    /// a `Dispatch` for each request that clears the rating gate, a `Rejection`
    /// for each refused prose-bearing request. Test-only. Surviving a
    /// `configure` swap is guaranteed because the recorder lives on the router
    /// struct, not the runtime it replaces.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install_dispatch_recorder(&self) -> anyhow::Result<DispatchLog> {
        let log: DispatchLog = Arc::new(std::sync::Mutex::new(Vec::new()));
        *self
            .dispatch_log
            .write()
            .map_err(|_| poisoned_lock("dispatch log write lock"))? = Some(log.clone());
        Ok(log)
    }

    /// Append a record to the installed dispatch recorder, if any. No-op when
    /// no recorder is installed (the common case). Test-only.
    #[cfg(any(test, feature = "test-support"))]
    fn record_dispatch(&self, record: DispatchRecord) -> anyhow::Result<()> {
        if let Some(log) = self
            .dispatch_log
            .read()
            .map_err(|_| poisoned_lock("dispatch log read lock"))?
            .as_ref()
        {
            log.lock()
                .map_err(|_| poisoned_lock("dispatch log lock"))?
                .push(record);
        }
        Ok(())
    }

    fn from_loaded_config(loaded: LoadedAgentConfig) -> Self {
        let http_client = reqwest::Client::new();
        let runtime = runtime_from_loaded_config(&http_client, loaded);
        let router = Self {
            runtime: Arc::new(RwLock::new(runtime)),
            http_client,
            health_generation: Arc::new(AtomicU64::new(0)),
            usage_pool: None,
            token_count_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            tokenizer_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            #[cfg(any(test, feature = "test-support"))]
            dispatch_log: Arc::new(RwLock::new(None)),
        };
        router.refresh_health_heartbeat();
        router
    }

    pub fn list_routes(&self) -> anyhow::Result<Vec<ModelRoute>> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        let mut routes: Vec<ModelRoute> = runtime.routes.values().cloned().collect();
        routes.extend(runtime.rating_routes.values().cloned());
        Ok(routes)
    }

    /// Like `list_routes` but each entry carries the optional `rating` the
    /// route was bound to. Default-rule bindings have `rating = None`;
    /// per-rating overrides carry the lowercase rating string. Use this when
    /// you need to disambiguate two ModelRoute entries with the same
    /// `route_name` (e.g. one default + one explicit override).
    /// Stable identity of the route's resolved agent/provider configuration,
    /// used in cache keys. Includes the agent id and endpoint so repointing an
    /// agent or swapping a rating override invalidates semantic reports.
    pub fn resolved_route_identity(
        &self,
        route_name: &str,
        rating: Option<&str>,
    ) -> anyhow::Result<Option<String>> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        let Some(route) = resolve_route(&runtime, route_name, rating) else {
            return Ok(None);
        };
        let settings = format!(
            "route={route_name}|adapter={}|model={}|max_tokens={:?}|temperature={:?}|reasoning_effort={:?}|extra_body={}",
            route.adapter_kind,
            route.model_name,
            route.max_tokens,
            route.temperature,
            route.reasoning_effort,
            extra_body_digest(&route.extra_body)
        );
        if let Some(agent) = runtime.agents.get(&route.model_name) {
            Ok(Some(format!(
                "agent={}|provider={}|endpoint={}|model={}|max_context={:?}|quality={:?}|settings={settings}",
                agent.config.id,
                agent.config.provider,
                agent.config.endpoint,
                agent.config.model,
                agent.config.max_context,
                agent.config.quality_tier
            )))
        } else {
            Ok(Some(format!(
                "builtin|adapter={}|model={}|purpose={}|settings={settings}",
                route.adapter_kind, route.model_name, route.purpose
            )))
        }
    }

    /// Return only a digest of effective dispatch settings. Raw destinations,
    /// provider payload fields and secret values stay at the router.
    pub fn draft_dispatch_snapshot(
        &self,
        rating: &str,
    ) -> anyhow::Result<spindle_core::models::DraftDispatchSnapshot> {
        use sha2::{Digest, Sha256};
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        let route = resolve_cleared_route(&runtime, "draft", Some(rating))?;
        let agent = http_agent_for_route(&runtime, route)?;
        let config = &agent.config;
        let settings = match route.adapter_kind.as_str() {
            "http" => serde_json::json!({
                "endpoint": config.endpoint.trim_end_matches('/'),
                "credential_source": config.api_key_env,
                "body": http_completion_body(route, agent, Some(rating), "")?,
            }),
            "grok" => serde_json::json!({
                "endpoint": config.endpoint.trim(),
                "model": config.model.trim(),
                "system_prompt": system_prompt_for_request(route, Some(rating)),
                "effort": config.effort,
                "max_turns": config.max_turns.unwrap_or(DEFAULT_GROK_MAX_TURNS),
                "profile": config.agent_profile,
                "cwd": config.working_directory,
                "allow_tools": config.allow_tools,
                "deny_tools": config.deny_tools,
                "extra_args": config.extra_args,
            }),
            "cli" => serde_json::json!({
                "command": if config.endpoint.trim().is_empty() {
                    std::env::var("SPINDLE_MODEL_CLI_COMMAND").ok()
                } else {
                    Some(config.endpoint.trim().to_owned())
                },
            }),
            adapter => anyhow::bail!("unsupported adapter for draft dispatch snapshot: {adapter}"),
        };
        let digest = Sha256::digest(serde_json::to_vec(&(
            &route.route_name,
            &route.adapter_kind,
            &config.id,
            &config.provider,
            settings,
        ))?);
        Ok(spindle_core::models::DraftDispatchSnapshot {
            agent_id: config.id.clone(),
            adapter_kind: route.adapter_kind.clone(),
            configuration_digest: format!("{digest:x}"),
            runtime_revision: runtime.draft_dispatch_revision.clone(),
        })
    }

    pub fn list_route_bindings(&self) -> anyhow::Result<Vec<RouteBinding>> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        let mut out: Vec<RouteBinding> = runtime
            .routes
            .values()
            .cloned()
            .map(|route| RouteBinding {
                route,
                rating: None,
            })
            .collect();
        out.extend(
            runtime
                .rating_routes
                .iter()
                .map(|((_, rating), route)| RouteBinding {
                    route: route.clone(),
                    rating: Some(rating.clone()),
                }),
        );
        Ok(out)
    }

    pub fn configure(&self, explicit_path: Option<&str>) -> anyhow::Result<ConfigureAgentsOutput> {
        let loaded = match load_agent_config(explicit_path) {
            Ok(loaded) => loaded,
            Err(error) => {
                let err_msg = format!("{error:#}");
                tracing::error!(
                    config_path = ?explicit_path,
                    error = %err_msg,
                    "failed to load agent configuration"
                );
                if let Ok(mut runtime) = self.runtime.write() {
                    if let Some(path) = explicit_path {
                        runtime.source_path = Some(path.to_string());
                    }
                    runtime.config_error = Some(err_msg);
                }
                return Err(error);
            }
        };
        let warnings = configuration_warnings(&loaded);
        for warning in &warnings {
            tracing::warn!(source_path = ?loaded.source_path, "agent config lint: {warning}");
        }
        let health_checks = health_checks_enabled(&loaded);
        let runtime = runtime_from_loaded_config(&self.http_client, loaded.clone());
        *self
            .runtime
            .write()
            .map_err(|_| poisoned_lock("model router write lock"))? = runtime;
        self.token_count_cache
            .lock()
            .map_err(|_| poisoned_lock("token count cache"))?
            .clear();
        self.tokenizer_cache
            .lock()
            .map_err(|_| poisoned_lock("tokenizer cache"))?
            .clear();
        self.refresh_health_heartbeat();
        Ok(ConfigureAgentsOutput {
            source_path: loaded.source_path,
            agents_loaded: loaded.agents.len(),
            routing_rules_loaded: loaded.routing.len(),
            health_checks_enabled: health_checks,
            warnings,
        })
    }

    pub fn config_error(&self) -> anyhow::Result<Option<String>> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(runtime.config_error.clone())
    }

    /// Verify — without any network I/O — that the `draft` route can serve a
    /// scene of the given content rating. Resolves the rating-aware route,
    /// maps it back to its configured agent (if any), and reports the first
    /// unmet requirement: no resolvable route, an unset `api_key_env`, or the
    /// agent's declared `ratings` list not covering the rating (ASCII-lowercase
    /// comparison). A route that falls back to a built-in local route has no
    /// external agent, serves every rating, and is never flagged.
    pub fn draft_route_preflight(&self, rating: &str) -> anyhow::Result<DraftRoutePreflight> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(route_preflight(&runtime, "draft", rating))
    }

    /// Verify — without network I/O — that the `review` route can serve a scene
    /// of the given content rating. Mirrors [`draft_route_preflight`] for the
    /// checkpoint automation (evolution §3.3): an `auto_advisory` / `auto_strict`
    /// run runs its sampled dual-persona reviews AND its deep dual-persona
    /// consistency pass through the `review` route, so that route must be
    /// rating-cleared for every rating in the run's range before the run starts
    /// (§3.3 precondition (a); (b) — a deep-check-capable review route —
    /// collapses into (a) today because the same `review` route serves the
    /// deep pass). Config-level only; a built-in local review route serves every
    /// rating and is never flagged.
    pub fn review_route_preflight(&self, rating: &str) -> anyhow::Result<DraftRoutePreflight> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(route_preflight(&runtime, "review", rating))
    }

    /// Verify — without network I/O — that creative planning can dispatch to a
    /// real configured model for `route_task` (`"plan"` or `"outline"`).
    ///
    /// Rules (`docs/planning-engine-design.md` §3):
    /// - Resolves `route_task` first; only falls back to `"review"` when
    ///   `route_task` is unconfigured AND `allow_review_backend` is explicitly true.
    /// - Rejects built-in defaults and local/stub adapters (`adapter_kind == "local"`).
    /// - Rejects unset `api_key_env` (reporting only the variable name).
    /// - When `rating_ceiling` is supplied, requires the agent's declared
    ///   `ratings` list to cover that ceiling.
    pub fn planning_route_preflight(
        &self,
        route_task: &str,
        allow_review_backend: bool,
        rating_ceiling: Option<spindle_core::models::ContentRating>,
    ) -> anyhow::Result<Result<PlanningResolvedRoute, spindle_core::planning::PlanningRouteProblem>>
    {
        Ok(self
            .planning_backend_preflight(route_task, allow_review_backend, rating_ceiling)?
            .map(|backend| backend.resolved))
    }

    pub(crate) fn planning_backend_preflight(
        &self,
        route_task: &str,
        allow_review_backend: bool,
        rating_ceiling: Option<spindle_core::models::ContentRating>,
    ) -> anyhow::Result<Result<PlanningBackendBinding, spindle_core::planning::PlanningRouteProblem>>
    {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(
            Self::resolve_planning_route(
                &runtime,
                route_task,
                allow_review_backend,
                rating_ceiling,
            )
            .map(|(backend, _)| backend),
        )
    }

    fn resolve_planning_route<'r>(
        runtime: &'r RuntimeConfig,
        route_task: &str,
        allow_review_backend: bool,
        rating_ceiling: Option<spindle_core::models::ContentRating>,
    ) -> Result<
        (PlanningBackendBinding, &'r ModelRoute),
        spindle_core::planning::PlanningRouteProblem,
    > {
        let rating_str = rating_ceiling
            .as_ref()
            .map(spindle_core::models::ContentRating::as_str);
        let candidate = if let Some(route) = resolve_route(runtime, route_task, rating_str) {
            Some(route)
        } else if allow_review_backend {
            resolve_route(runtime, "review", rating_str)
        } else {
            None
        };
        let Some(route) = candidate else {
            return Err(spindle_core::planning::PlanningRouteProblem::MissingRoute {
                route_task: route_task.to_string(),
                allow_review_backend,
            });
        };
        if route.builtin_default || route.adapter_kind == "local" {
            return Err(
                spindle_core::planning::PlanningRouteProblem::LocalStubRejected {
                    route_task: route_task.to_string(),
                    resolved_route: route.route_name.clone(),
                    agent_name: route.model_name.clone(),
                    adapter_kind: route.adapter_kind.clone(),
                    builtin_default: route.builtin_default,
                },
            );
        }
        let Some(agent) = runtime.agents.get(&route.model_name) else {
            return Err(
                spindle_core::planning::PlanningRouteProblem::LocalStubRejected {
                    route_task: route_task.to_string(),
                    resolved_route: route.route_name.clone(),
                    agent_name: route.model_name.clone(),
                    adapter_kind: route.adapter_kind.clone(),
                    builtin_default: route.builtin_default,
                },
            );
        };
        if let Some(env_var) = agent.config.api_key_env.as_deref()
            && agent.resolved_api_key.is_none()
            && std::env::var(env_var).is_err()
        {
            return Err(
                spindle_core::planning::PlanningRouteProblem::MissingApiKey {
                    route_task: route_task.to_string(),
                    resolved_route: route.route_name.clone(),
                    agent_name: agent.config.id.clone(),
                    env_var: env_var.to_string(),
                },
            );
        }
        if let Some(ceiling) = rating_ceiling {
            let rating_norm = ceiling.as_str();
            let covered = agent
                .config
                .ratings
                .iter()
                .any(|declared| declared.trim().eq_ignore_ascii_case(rating_norm));
            if !covered {
                return Err(
                    spindle_core::planning::PlanningRouteProblem::RatingNotCovered {
                        route_task: route_task.to_string(),
                        resolved_route: route.route_name.clone(),
                        agent_name: agent.config.id.clone(),
                        rating_ceiling: ceiling,
                    },
                );
            }
        }
        let endpoint = if route.adapter_kind == "http" {
            agent.config.endpoint.trim_end_matches('/')
        } else {
            agent.config.endpoint.trim()
        };
        // Compare the effective extensions conservatively. Exempt only known
        // top-level sampling controls with their documented wire shapes.
        // Dispatch still uses the full route, including every sampling field.
        let recipient_body_fields = route
            .extra_body
            .iter()
            .filter(|(key, value)| {
                let sampling_control = match key.as_str() {
                    "seed" | "top_k" => value.is_i64(),
                    "temperature" | "top_p" => value.is_number(),
                    "stop" => value
                        .as_array()
                        .is_some_and(|stops| stops.iter().all(serde_json::Value::is_string)),
                    _ => false,
                };
                !sampling_control
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Ok((
            PlanningBackendBinding {
                resolved: PlanningResolvedRoute {
                    route_task: route_task.to_string(),
                    resolved_route: route.route_name.clone(),
                    agent_name: agent.config.id.clone(),
                    adapter_kind: route.adapter_kind.clone(),
                    model: agent.config.model.clone(),
                },
                provider: agent.config.provider.clone(),
                endpoint: endpoint.to_owned(),
                agent_profile: agent.config.agent_profile.clone(),
                working_directory: agent.config.working_directory.clone(),
                recipient_body_fields,
                extra_args: agent.config.extra_args.clone(),
            },
            route,
        ))
    }

    pub(crate) fn prepare_planning_dispatch(
        &self,
        route_task: &str,
        allow_review_backend: bool,
        rating_ceiling: Option<spindle_core::models::ContentRating>,
    ) -> anyhow::Result<Result<PlanningDispatch, spindle_core::planning::PlanningRouteProblem>>
    {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?
            .clone();
        let (backend, route) = match Self::resolve_planning_route(
            &runtime,
            route_task,
            allow_review_backend,
            rating_ceiling.clone(),
        ) {
            Ok((backend, route)) => (backend, route.clone()),
            Err(problem) => return Ok(Err(problem)),
        };
        Ok(Ok(PlanningDispatch {
            backend,
            runtime,
            route,
            rating_ceiling,
        }))
    }

    pub async fn complete_planning(
        &self,
        resolved: &PlanningResolvedRoute,
        rating_ceiling: Option<spindle_core::models::ContentRating>,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u32,
        context: RequestContext,
    ) -> anyhow::Result<ModelResponse> {
        let dispatch = self
            .prepare_planning_dispatch(
                &resolved.route_task,
                resolved.resolved_route == "review",
                rating_ceiling,
            )?
            .map_err(|problem| {
                anyhow::anyhow!("planning route is no longer eligible: {problem:?}")
            })?;
        anyhow::ensure!(
            dispatch.backend.resolved == *resolved,
            "planning route changed since preflight"
        );
        self.complete_admitted_planning(
            &dispatch,
            system_prompt,
            user_prompt,
            max_output_tokens,
            context,
        )
        .await
    }

    pub(crate) async fn complete_admitted_planning(
        &self,
        dispatch: &PlanningDispatch,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u32,
        context: RequestContext,
    ) -> anyhow::Result<ModelResponse> {
        let mut policy = PlanningWirePolicy::default();
        loop {
            match self
                .complete_planning_wire(
                    dispatch,
                    system_prompt,
                    user_prompt,
                    max_output_tokens,
                    &context,
                    &policy,
                )
                .await
            {
                Ok(response) => return Ok(response),
                Err(failure) => {
                    let Some(delay) = policy.retry_delay(&failure) else {
                        return Err(failure.source);
                    };
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    pub(crate) async fn complete_planning_wire(
        &self,
        dispatch: &PlanningDispatch,
        system_prompt: &str,
        user_prompt: &str,
        max_output_tokens: u32,
        context: &RequestContext,
        policy: &PlanningWirePolicy,
    ) -> Result<ModelResponse, PlanningDispatchFailure> {
        let start = std::time::Instant::now();
        let rating_str = dispatch
            .rating_ceiling
            .as_ref()
            .map(spindle_core::models::ContentRating::as_str);
        let runtime = &dispatch.runtime;
        let mut route_for_call = dispatch.route.clone();
        route_for_call.system_prompt = system_prompt.to_string();
        route_for_call.max_tokens = Some(
            route_for_call
                .max_tokens
                .map_or(max_output_tokens, |m| m.min(max_output_tokens)),
        );
        #[cfg(any(test, feature = "test-support"))]
        self.record_dispatch(DispatchRecord::Dispatch {
            route: dispatch.backend.resolved.resolved_route.clone(),
            agent: dispatch_agent_label(runtime, &route_for_call),
            rating: rating_str.map(ToString::to_string),
            prompt: user_prompt.to_string(),
        })
        .map_err(PlanningDispatchFailure::unsent)?;
        let result = match route_for_call.adapter_kind.as_str() {
            "http" => {
                let injected_json_mode = !policy.omit_injected_json_format
                    && !route_for_call.extra_body.contains_key("response_format");
                if injected_json_mode {
                    route_for_call.extra_body.insert(
                        "response_format".to_string(),
                        serde_json::json!({"type": "json_object"}),
                    );
                }
                self.run_planning_http_wire(
                    runtime,
                    &route_for_call,
                    rating_str,
                    user_prompt,
                    injected_json_mode,
                )
                .await
            }
            "cli" => {
                let combined = format!("{system_prompt}\n\n{user_prompt}");
                self.run_cli_wire(runtime, &route_for_call, &combined).await
            }
            "grok" => {
                self.run_grok_wire(
                    runtime,
                    &route_for_call,
                    rating_str,
                    Some(context),
                    user_prompt,
                )
                .await
            }
            other => Err(PlanningDispatchFailure::unsent(anyhow::anyhow!(
                "unsupported planning model adapter kind: {other}"
            ))),
        };
        let mut result = result.map_err(anyhow::Error::new);
        self.record_usage(
            &dispatch.backend.resolved.resolved_route,
            rating_str,
            Some(context),
            user_prompt,
            false,
            Some(&route_for_call),
            start,
            &mut result,
        )
        .await;
        result.map_err(|error| {
            error
                .downcast()
                .unwrap_or_else(PlanningDispatchFailure::responded)
        })
    }

    /// Verify — without network I/O — that canon mining can serve a scene of
    /// the given content rating through its fallback ladder (evolution §2.3):
    /// the `mine` route, or the `review` route as fallback. Returns `None` when
    /// EITHER route resolves clear for the rating (a built-in local route on
    /// either serves every rating), and `Some(problem)` only when the ladder is
    /// exhausted — no cleared route for the rating on either `mine` or `review`.
    /// The reported problem is the `mine`-route problem (the primary role),
    /// mirroring `draft_route_preflight`'s shape for the caller's message.
    pub fn mine_fallback_preflight(
        &self,
        rating: &str,
    ) -> anyhow::Result<Option<DraftRoutePreflight>> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        let mine = route_preflight(&runtime, "mine", rating);
        // Cleared via mine, or (fallback) via review → the ladder is servable.
        let review_clears = route_preflight(&runtime, "review", rating)
            .problem
            .is_none();
        if mine.problem.is_none() || review_clears {
            return Ok(None);
        }
        // Ladder exhausted: report the primary (mine) route's problem.
        Ok(Some(mine))
    }

    /// Verify — without network I/O — whether a route's resolved agent declares
    /// the given rating. Reuses the same config-level reachability as
    /// [`draft_route_preflight`]: resolve the rating-aware route, map it to its
    /// configured agent, and check the declared `ratings` list (ASCII-lowercase
    /// compare). A route that falls back to a built-in local route has no agent,
    /// serves every rating, and returns `true`.
    ///
    /// Used by the style-refresh source-side rating discipline (evolution §3.9 /
    /// §4): explicit style-edit candidates are withheld from a refresh unless the
    /// non-prose-bearing `style_analyze` route's agent declares explicit — the
    /// filter protects at the SOURCE (an explicit example never reaches an
    /// analyzer that never declared explicit coverage), mirroring the
    /// prose-bearing dispatch gate.
    /// Resolve `route_name` for `rating` and report the TYPED clearance error
    /// without dispatching anything.
    ///
    /// Callers that hand their model work to a background task need this: a
    /// clearance failure must still surface to the CALLER with its real type
    /// (`RouteClearanceError`), because downstream code distinguishes an
    /// uncleared route from a transient failure by `downcast_ref`. Flattening it
    /// to a string inside a detached task turns an honest "skip, fall back to
    /// manual" into an opaque "blocked".
    pub fn check_route_clearance(
        &self,
        route_name: &str,
        rating: Option<&str>,
    ) -> Result<(), RouteClearanceError> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| RouteClearanceError::LockPoisoned {
                lock: "model router read lock",
            })?;
        resolve_cleared_route(&runtime, route_name, rating).map(|_| ())
    }

    pub fn route_clears_rating(&self, route_name: &str, rating: &str) -> anyhow::Result<bool> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        // "Declares the rating" — a missing API key means the DECLARED agent is
        // unreachable, not that it fails to declare the rating; only an
        // unresolvable route or an agent that does not declare the rating counts
        // as "not cleared" for the source-side discipline.
        Ok(
            match route_preflight(&runtime, route_name, rating).problem {
                None | Some(DraftRoutePreflightProblem::MissingApiKey { .. }) => true,
                Some(DraftRoutePreflightProblem::Unresolved)
                | Some(DraftRoutePreflightProblem::RatingNotCovered) => false,
            },
        )
    }

    pub fn list_agents(&self) -> anyhow::Result<ListAgentsOutput> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(ListAgentsOutput {
            source_path: runtime.source_path.clone(),
            health_checks_enabled: runtime.health_checks_enabled,
            agents: agent_statuses(&runtime)
                .into_iter()
                .map(|agent| AgentSummary {
                    id: agent.id,
                    name: agent.name,
                    provider: agent.provider,
                    endpoint: agent.endpoint,
                    model: agent.model,
                    max_context: agent.max_context,
                    ratings: agent.ratings,
                    quality_tier: agent.quality_tier,
                    capabilities: agent.capabilities,
                    notes: agent.notes,
                    status: match agent.status {
                        AgentStatus::Active => AgentConfigStatus::Active,
                        AgentStatus::MissingApiKey => AgentConfigStatus::MissingApiKey,
                        AgentStatus::Unreachable => AgentConfigStatus::Unreachable,
                    },
                    health: AgentHealthSummary {
                        checked: agent.health.checked,
                        reachable: agent.health.reachable,
                        status_code: agent.health.status_code,
                        message: agent.health.message,
                    },
                    route_names: agent.route_names,
                })
                .collect(),
            config_error: runtime.config_error.clone(),
        })
    }

    pub fn routing_config(&self) -> anyhow::Result<AgentRoutingConfigOutput> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?;
        Ok(AgentRoutingConfigOutput {
            source_path: runtime.source_path.clone(),
            health_checks_enabled: runtime.health_checks_enabled,
            rules: runtime
                .routing_rules
                .iter()
                .map(|rule| {
                    let adapter_kind = runtime
                        .agents
                        .get(&rule.agent)
                        .map(|agent| adapter_kind_for_agent(&agent.config))
                        .unwrap_or_default();
                    let caller_should_send_brief = adapter_pulls_canon_via_mcp(&adapter_kind);
                    let reasoning_effort = rule
                        .reasoning_effort
                        .as_deref()
                        .or_else(|| {
                            runtime
                                .agents
                                .get(&rule.agent)
                                .and_then(|agent| agent.config.reasoning_effort.as_deref())
                        })
                        .map(|effort| effort.trim().to_ascii_lowercase());
                    AgentRoutingRuleSummary {
                        route_name: rule.route.clone(),
                        agent_id: rule.agent.clone(),
                        fallback_agent_id: rule.fallback.clone(),
                        purpose: rule.purpose.clone(),
                        system_prompt: rule.system_prompt.clone(),
                        max_tokens: rule.max_tokens,
                        temperature: rule.temperature,
                        stop: rule.stop.clone(),
                        rating: rule.rating.clone(),
                        reasoning_effort,
                        adapter_kind,
                        caller_should_send_brief,
                    }
                })
                .collect(),
        })
    }

    pub async fn test_agent(
        &self,
        agent_id: &str,
        prompt: Option<&str>,
        route: Option<&str>,
        rating: Option<&str>,
    ) -> anyhow::Result<TestAgentOutput> {
        self.test_agent_with_context(agent_id, prompt, route, rating, None)
            .await
    }

    pub async fn test_agent_with_context(
        &self,
        agent_id: &str,
        prompt: Option<&str>,
        route: Option<&str>,
        rating: Option<&str>,
        context: Option<RequestContext>,
    ) -> anyhow::Result<TestAgentOutput> {
        self.test_agent_with_context_and_call_id(agent_id, prompt, route, rating, context, false)
            .await
            .map(|(output, _)| output)
    }

    pub(crate) async fn test_agent_with_context_and_call_id(
        &self,
        agent_id: &str,
        prompt: Option<&str>,
        route: Option<&str>,
        rating: Option<&str>,
        context: Option<RequestContext>,
        run_scope_fixed: bool,
    ) -> anyhow::Result<(TestAgentOutput, Option<String>)> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?
            .clone();
        let route_name = select_test_agent_route(&runtime, agent_id, route, rating)?;

        let request = ModelRequest {
            route: route_name.clone(),
            prompt: prompt
                .unwrap_or("Write two short lines that confirm the model is reachable.")
                .to_string(),
            rating: rating.map(ToString::to_string),
            context,
        };
        let response = self
            .complete_with_limits(
                &request,
                None,
                None,
                HttpCompletionPath::Initial,
                run_scope_fixed,
            )
            .await?;
        let call_id = response.call_id;
        Ok((
            TestAgentOutput {
                agent_id: agent_id.to_string(),
                route_name,
                adapter_kind: response.adapter_kind,
                model_name: response.model_name,
                health_checked: runtime.health_checks_enabled,
                output: response.output,
                truncated: response.truncated,
                generation_id: None,
                generation_agent_id: None,
                generation_output_sha256: None,
            },
            call_id,
        ))
    }

    fn resolve_route_for_telemetry(
        &self,
        route_name: &str,
        rating: Option<&str>,
    ) -> Option<ModelRoute> {
        let runtime = self.runtime.read().ok()?;
        resolve_route(&runtime, route_name, rating).cloned()
    }

    pub async fn complete(&self, request: &ModelRequest) -> anyhow::Result<ModelResponse> {
        self.complete_with_limits(request, None, None, HttpCompletionPath::Initial, false)
            .await
    }

    /// Read only the supplied text through a configured HTTP completion.
    /// Resolve clearance and validate the adapter from the same runtime we dispatch.
    pub(crate) async fn complete_inline_reader(
        &self,
        request: &ModelRequest,
    ) -> anyhow::Result<ModelResponse> {
        self.complete_with_limits(request, None, None, HttpCompletionPath::InlineReader, false)
            .await
    }

    /// Complete with the dispatcher's resolved run scope, including an absent run.
    pub(crate) async fn complete_for_generation(
        &self,
        request: &ModelRequest,
    ) -> anyhow::Result<ModelResponse> {
        self.complete_with_limits(request, None, None, HttpCompletionPath::Initial, true)
            .await
    }

    /// Run a model call for a consumer that derives its results locally.
    pub(crate) async fn complete_for_acknowledgment(
        &self,
        request: &ModelRequest,
    ) -> anyhow::Result<()> {
        self.complete_with_limits(
            request,
            None,
            None,
            HttpCompletionPath::Acknowledgment,
            false,
        )
        .await
        .map(drop)
    }

    /// Complete with a hard per-call output-token cap applied to the resolved
    /// route before dispatch. Used by model-backed passes that have a tighter
    /// ceiling than the route's configured default.
    pub async fn complete_bounded(
        &self,
        request: &ModelRequest,
        max_tokens: u32,
    ) -> anyhow::Result<ModelResponse> {
        self.complete_with_limits(
            request,
            Some(max_tokens),
            None,
            HttpCompletionPath::Initial,
            false,
        )
        .await
    }

    /// Complete one model-backed deep consistency check under the configured
    /// per-call wall-clock budget. A timeout is returned as the typed
    /// [`DeepCheckTimedOut`] error so the audit can mark that unit
    /// INCONCLUSIVE and continue instead of failing the whole pass.
    pub async fn complete_deep(&self, request: &ModelRequest) -> anyhow::Result<ModelResponse> {
        let timeout = self.deep_check_timeout();
        self.complete_with_limits(
            request,
            None,
            Some(timeout),
            HttpCompletionPath::Initial,
            false,
        )
        .await
    }

    /// Per-call wall-clock budget for deep consistency checks. Falls back to
    /// the documented default if the runtime lock is poisoned.
    pub fn deep_check_timeout(&self) -> Duration {
        self.runtime
            .read()
            .map(|runtime| runtime.deep_check_timeout)
            .unwrap_or_else(|_| {
                Duration::from_millis(crate::agent_config::DEFAULT_DEEP_CHECK_TIMEOUT_MS)
            })
    }

    async fn complete_with_limits(
        &self,
        request: &ModelRequest,
        max_tokens_override: Option<u32>,
        wall_clock_timeout: Option<Duration>,
        path: HttpCompletionPath,
        run_scope_fixed: bool,
    ) -> anyhow::Result<ModelResponse> {
        let start = std::time::Instant::now();
        let mut resolved_route =
            self.resolve_route_for_telemetry(&request.route, request.rating.as_deref());
        if let Some(limit) = max_tokens_override
            && let Some(route) = &mut resolved_route
        {
            route.max_tokens = Some(route.max_tokens.unwrap_or(limit).min(limit));
        }
        // Leave time inside the engine's 60-second foreground bound to record
        // timeout attribution, rather than cancelling before the ledger write.
        let completion = self.complete_inner(request, max_tokens_override, path);
        let mut result = if request.route == "extract" {
            tokio::time::timeout(Duration::from_secs(55), completion)
                .await
                .unwrap_or_else(|_| Err(anyhow::Error::new(ExtractionTimedOut)))
        } else if let Some(limit) = wall_clock_timeout {
            match tokio::time::timeout(limit, completion).await {
                Ok(result) => result,
                Err(_) => Err(anyhow::Error::new(DeepCheckTimedOut {
                    timeout_ms: u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
                })),
            }
        } else {
            completion.await
        };
        self.record_bound_usage(
            &request.route,
            request.rating.as_deref(),
            request.context.as_ref(),
            &request.prompt,
            false,
            resolved_route.as_ref(),
            start,
            &mut result,
            usage::UsageBinding {
                run_scope_fixed,
                ..Default::default()
            },
        )
        .await;
        result
    }

    async fn complete_inner(
        &self,
        request: &ModelRequest,
        max_tokens_override: Option<u32>,
        path: HttpCompletionPath,
    ) -> anyhow::Result<ModelResponse> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?
            .clone();
        // Rating-gated dispatch chokepoint (evolution §4 rule 2): every prose-
        // bearing completion resolves through `resolve_cleared_route`, so an
        // explicit-rated request whose agent is not cleared errors here rather
        // than reaching an uncleared model. The typed `RouteClearanceError` is
        // preserved through anyhow so callers can `downcast_ref` to honest-skip
        // with a rating-not-covered message (never any prose). Non-prose routes
        // and rating-None requests pass straight through.
        let route = match resolve_cleared_route(&runtime, &request.route, request.rating.as_deref())
        {
            Ok(route) => route,
            Err(err) => {
                #[cfg(any(test, feature = "test-support"))]
                self.record_dispatch(DispatchRecord::Rejection {
                    route: request.route.clone(),
                    rating: request.rating.clone(),
                    error: err.to_string(),
                })?;
                return Err(anyhow::Error::new(err));
            }
        };

        if path == HttpCompletionPath::InlineReader {
            validate_inline_reader_route(route)?;
        }
        #[cfg(any(test, feature = "test-support"))]
        self.record_dispatch(DispatchRecord::Dispatch {
            route: request.route.clone(),
            agent: dispatch_agent_label(&runtime, route),
            rating: request.rating.clone(),
            prompt: request.prompt.clone(),
        })?;

        let mut bounded_route = route.clone();
        if let Some(limit) = max_tokens_override {
            bounded_route.max_tokens = Some(bounded_route.max_tokens.unwrap_or(limit).min(limit));
        }
        if request.route == "extract" && route.adapter_kind != "http" {
            // Shadow extraction has no tool authority. Agentic/CLI routes must
            // not gain access to a project's write tools through this pass.
            return Err(anyhow::Error::new(UnsupportedExtractionAdapter));
        }
        let route = &bounded_route;

        match route.adapter_kind.as_str() {
            "local" => {
                // The local stub errors (rather than fabricating) for an
                // unconfigured production route (bug 6a); the typed
                // NoModelConfiguredError is preserved through anyhow so callers
                // can downcast_ref to distinguish it from a transient failure.
                let output =
                    local_completion(route, &request.prompt).map_err(anyhow::Error::new)?;
                Ok(ModelResponse {
                    adapter_kind: route.adapter_kind.clone(),
                    model_name: route.model_name.clone(),
                    output,
                    truncated: false,
                    ..Default::default()
                })
            }
            "cli" => self.run_cli(&runtime, route, &request.prompt).await,
            "http" => {
                self.run_http_completion(
                    &runtime,
                    route,
                    request.rating.as_deref(),
                    &request.prompt,
                    request.route != "extract",
                    path,
                )
                .await
            }
            "grok" => {
                self.run_grok(
                    &runtime,
                    route,
                    request.rating.as_deref(),
                    request.context.as_ref(),
                    &request.prompt,
                )
                .await
            }
            other => Err(anyhow::anyhow!("unsupported model adapter kind: {other}")),
        }
    }

    pub fn embedding_version(&self) -> anyhow::Result<String> {
        Ok(self.embedding_session()?.version().to_string())
    }

    pub(crate) fn embedding_session(&self) -> anyhow::Result<EmbeddingSession> {
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?
            .clone();
        Ok(EmbeddingSession::from_runtime(
            self.http_client.clone(),
            &runtime,
        ))
    }

    pub async fn embed_text(&self, input: &str) -> anyhow::Result<Vec<f64>> {
        self.embedding_session()?.embed_text(input).await
    }

    /// Embed for one explicit index generation. Token-hash generations use the
    /// requested dimension directly; HTTP generations must be configured and
    /// must return exactly that dimension with finite values.
    pub(crate) async fn embed_for_generation(
        &self,
        input: &str,
        provider: spindle_core::embeddings::EmbeddingProviderKindV1,
        dimension: usize,
    ) -> anyhow::Result<Vec<f64>> {
        use spindle_core::embeddings::{
            EmbeddingNormalizationV1, EmbeddingProviderKindV1, normalize_embedding,
            token_hash_embedding, validate_embedding_vector,
        };
        let vector = match provider {
            EmbeddingProviderKindV1::TokenHash => token_hash_embedding(input, dimension),
            EmbeddingProviderKindV1::Http => {
                let session = self.embedding_session()?;
                if matches!(session.backend, EmbeddingBackend::TokenHash) {
                    anyhow::bail!(
                        "embedding provider http requested but no HTTP embedding route is configured"
                    );
                }
                let vector = session.embed_text(input).await?;
                validate_embedding_vector(&vector, dimension)?;
                vector
            }
        };
        validate_embedding_vector(&vector, dimension)?;
        Ok(normalize_embedding(vector, EmbeddingNormalizationV1::L2))
    }

    fn refresh_health_heartbeat(&self) {
        let generation = self.health_generation.fetch_add(1, Ordering::SeqCst) + 1;
        // The heartbeat cannot propagate an error (it runs from infallible
        // constructors and detached threads), so a poisoned lock skips the
        // spawn with a warning. Nothing is recovered: the poison is sticky,
        // and every request path surfaces it as `Err` on its own lock.
        let runtime = match self.runtime.read() {
            Ok(runtime) => runtime.clone(),
            Err(_) => {
                tracing::warn!("health heartbeat skipped: model router read lock poisoned");
                return;
            }
        };
        if !runtime.health_checks_enabled || runtime.agents.is_empty() {
            return;
        }
        let Some(interval) = health_heartbeat_interval() else {
            return;
        };
        spawn_health_heartbeat(
            Arc::downgrade(&self.runtime),
            self.health_generation.clone(),
            generation,
            self.http_client.clone(),
            interval,
        );
    }

    /// Continue a truncated completion by replaying the conversation with the
    /// partial assistant response and asking the model to pick up where it
    /// stopped. Returns the continuation fragment (not the full concatenated
    /// text — the caller is responsible for joining).
    ///
    /// `context` is honored by adapters that run in their own MCP session
    /// (grok-cli) so they can call `set_active_project` against the right
    /// project before pulling canon. HTTP adapters ignore it because the
    /// caller has already pre-packed the relevant context into the prompt.
    pub async fn complete_continuation(
        &self,
        route_name: &str,
        rating: Option<&str>,
        context: Option<&RequestContext>,
        original_prompt: &str,
        prior_output: &str,
    ) -> anyhow::Result<ModelResponse> {
        self.complete_continuation_with_parent(
            route_name,
            rating,
            context,
            original_prompt,
            prior_output,
            None,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn complete_continuation_with_parent(
        &self,
        route_name: &str,
        rating: Option<&str>,
        context: Option<&RequestContext>,
        original_prompt: &str,
        prior_output: &str,
        parent_agent_id: Option<&str>,
        run_scope_fixed: bool,
    ) -> anyhow::Result<ModelResponse> {
        let start = std::time::Instant::now();
        let runtime = self
            .runtime
            .read()
            .map_err(|_| poisoned_lock("model router read lock"))?
            .clone();
        // Validate against the same configuration used to send the request.
        // A concurrent reconfiguration must not switch the producing agent.
        if let Some(agent_id) = parent_agent_id {
            let route = resolve_cleared_route(&runtime, route_name, rating)?;
            anyhow::ensure!(
                route.model_name == agent_id,
                "parent_generation_id belongs to agent {agent_id:?}, but the continuation route now uses {:?}",
                route.model_name,
            );
        }
        let resolved_route = resolve_route(&runtime, route_name, rating);
        let mut result = self
            .complete_continuation_inner(
                &runtime,
                route_name,
                rating,
                context,
                original_prompt,
                prior_output,
            )
            .await;
        let combined_context = format!("{original_prompt}\n{prior_output}");
        self.record_bound_usage(
            route_name,
            rating,
            context,
            &combined_context,
            true,
            resolved_route,
            start,
            &mut result,
            usage::UsageBinding {
                run_scope_fixed,
                ..Default::default()
            },
        )
        .await;
        result
    }

    async fn complete_continuation_inner(
        &self,
        runtime: &RuntimeConfig,
        route_name: &str,
        rating: Option<&str>,
        context: Option<&RequestContext>,
        original_prompt: &str,
        prior_output: &str,
    ) -> anyhow::Result<ModelResponse> {
        // Same rating-gated chokepoint as `complete` — a continuation carries
        // the same prose and rating as the original request (I3), so an
        // uncleared prose-bearing continuation must fail here too.
        let route = match resolve_cleared_route(runtime, route_name, rating) {
            Ok(route) => {
                #[cfg(any(test, feature = "test-support"))]
                self.record_dispatch(DispatchRecord::Dispatch {
                    route: route_name.to_string(),
                    agent: dispatch_agent_label(runtime, route),
                    rating: rating.map(ToString::to_string),
                    // A continuation carries the same prose as the original
                    // request; recording the original prompt keeps the seam's
                    // no-leak sweep exact.
                    prompt: original_prompt.to_string(),
                })?;
                route
            }
            Err(err) => {
                #[cfg(any(test, feature = "test-support"))]
                self.record_dispatch(DispatchRecord::Rejection {
                    route: route_name.to_string(),
                    rating: rating.map(ToString::to_string),
                    error: err.to_string(),
                })?;
                return Err(anyhow::Error::new(err));
            }
        };

        match route.adapter_kind.as_str() {
            "http" => {
                self.continue_http(runtime, route, rating, original_prompt, prior_output)
                    .await
            }
            "grok" => {
                let prompt = build_grok_continuation_prompt(original_prompt, prior_output, context);
                self.run_grok(runtime, route, rating, context, &prompt)
                    .await
            }
            other => Err(anyhow::anyhow!(
                "continuation not supported for adapter kind: {other}"
            )),
        }
    }

    async fn run_cli(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        prompt: &str,
    ) -> anyhow::Result<ModelResponse> {
        self.run_cli_wire(runtime, route, prompt)
            .await
            .map_err(|failure| failure.source)
    }

    async fn run_cli_wire(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        prompt: &str,
    ) -> Result<ModelResponse, PlanningDispatchFailure> {
        // Dispatch the endpoint of the agent that passed clearance, not a
        // process-global command that could name a different agent.
        let command = runtime
            .agents
            .get(&route.model_name)
            .map(|agent| agent.config.endpoint.trim())
            .filter(|endpoint| !endpoint.is_empty())
            .map(str::to_string)
            .or_else(|| std::env::var("SPINDLE_MODEL_CLI_COMMAND").ok())
            .context("CLI agent needs an endpoint or SPINDLE_MODEL_CLI_COMMAND")
            .map_err(PlanningDispatchFailure::unsent)?;
        // Linux `MAX_ARG_STRLEN` is 128 KiB for a single argv. Host-embedded
        // draft prompts (scene context JSON + briefing + skill + shelf digest)
        // overflow that on later scenes. Small prompts keep the documented
        // `<endpoint> <route> <prompt>` contract; overflow mirrors grok-cli
        // and uses `--prompt-file`.
        let output = if prompt.len() > MAX_CLI_ARGV_PROMPT {
            let prompt_file = tempfile::Builder::new()
                .prefix("spindle-cli-")
                .suffix(".txt")
                .tempfile()
                .context("create cli prompt tempfile")
                .map_err(PlanningDispatchFailure::unsent)?;
            std::fs::write(prompt_file.path(), prompt)
                .context("write cli prompt tempfile")
                .map_err(PlanningDispatchFailure::unsent)?;
            let mut cmd = tokio::process::Command::new(&command);
            cmd.kill_on_drop(true)
                .arg(&route.route_name)
                .arg("--prompt-file")
                .arg(prompt_file.path());
            let output = wait_for_model_process(&mut cmd, Stdio::piped()).await?;
            drop(prompt_file);
            output
        } else {
            let mut cmd = tokio::process::Command::new(&command);
            cmd.kill_on_drop(true).arg(&route.route_name).arg(prompt);
            wait_for_model_process(&mut cmd, Stdio::piped()).await?
        };
        if !output.status.success() {
            return Err(PlanningDispatchFailure::responded(anyhow::anyhow!(
                "cli model adapter failed with status {}",
                output.status
            )));
        }
        Ok(ModelResponse {
            adapter_kind: route.adapter_kind.clone(),
            model_name: route.model_name.clone(),
            output: String::from_utf8(output.stdout)
                .map_err(PlanningDispatchFailure::responded)?
                .trim()
                .to_string(),
            truncated: false,
            ..Default::default()
        })
    }

    /// Drive the local `grok` CLI in single-turn headless mode. The agent's
    /// `endpoint` is the binary name or path (resolved via `PATH` when bare).
    /// The prompt is written to a tempfile and passed via `--prompt-file` to
    /// sidestep argv size limits and shell-escape edge cases. Grok inherits
    /// MCP server config from `~/.claude.json`, `~/.grok/config.toml`, and the
    /// project-scoped `.grok/config.toml` / `.mcp.json` discovered from the
    /// working directory, so it can call back into spindle's MCP server for
    /// canon lookups while drafting.
    async fn run_grok(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        context: Option<&RequestContext>,
        prompt: &str,
    ) -> anyhow::Result<ModelResponse> {
        self.run_grok_wire(runtime, route, rating, context, prompt)
            .await
            .map_err(|failure| failure.source)
    }

    async fn run_grok_wire(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        context: Option<&RequestContext>,
        prompt: &str,
    ) -> Result<ModelResponse, PlanningDispatchFailure> {
        let agent =
            http_agent_for_route(runtime, route).map_err(PlanningDispatchFailure::unsent)?;
        let system_prompt = grok_system_prompt(route, rating, context);
        let max_turns = agent.config.max_turns.unwrap_or(DEFAULT_GROK_MAX_TURNS);

        let prompt_file = tempfile::Builder::new()
            .prefix("spindle-grok-")
            .suffix(".txt")
            .tempfile()
            .context("create grok prompt tempfile")
            .map_err(PlanningDispatchFailure::unsent)?;
        std::fs::write(prompt_file.path(), prompt)
            .context("write grok prompt tempfile")
            .map_err(PlanningDispatchFailure::unsent)?;

        let binary = agent.config.endpoint.trim();
        if binary.is_empty() {
            return Err(PlanningDispatchFailure::unsent(anyhow::anyhow!(
                "grok-cli agent {} has empty endpoint; set it to the grok binary name or path",
                agent.config.id
            )));
        }

        let mut cmd = tokio::process::Command::new(binary);
        cmd.kill_on_drop(true);
        cmd.arg("--prompt-file").arg(prompt_file.path());
        cmd.arg("--output-format").arg("json");
        cmd.arg("--always-approve");
        cmd.arg("--max-turns").arg(max_turns.to_string());
        if !system_prompt.is_empty() {
            cmd.arg("--system-prompt-override").arg(&system_prompt);
        }
        let model = agent.config.model.trim();
        if !model.is_empty() {
            cmd.arg("--model").arg(model);
        }
        if let Some(profile) = agent.config.agent_profile.as_deref() {
            cmd.arg("--agent").arg(profile);
        }
        if let Some(effort) = agent.config.effort.as_deref() {
            cmd.arg("--effort").arg(effort);
        }
        if let Some(cwd) = agent.config.working_directory.as_deref() {
            cmd.arg("--cwd").arg(cwd);
        }
        for rule in &agent.config.allow_tools {
            cmd.arg("--allow").arg(rule);
        }
        for rule in &agent.config.deny_tools {
            cmd.arg("--deny").arg(rule);
        }
        for extra in &agent.config.extra_args {
            cmd.arg(extra);
        }
        // Forward Grok's live diagnostics while collecting its stdout envelope.
        let output = wait_for_model_process(&mut cmd, Stdio::inherit())
            .await
            .map_err(|mut failure| {
                let operation = if failure.delivery == DeliveryState::Unsent {
                    "spawn"
                } else {
                    "wait for"
                };
                failure.source = failure
                    .source
                    .context(format!("failed to {operation} grok CLI '{binary}'"));
                failure
            })?;
        // Hold the prompt file through completion so the child can read it.
        drop(prompt_file);

        let stdout = String::from_utf8(output.stdout)
            .context("grok stdout was not valid UTF-8")
            .map_err(PlanningDispatchFailure::responded)?;
        let (text, truncated) = parse_grok_envelope(&stdout, output.status.success())
            .with_context(|| format!("grok-cli agent {}", agent.config.id))
            .map_err(PlanningDispatchFailure::responded)?;
        Ok(ModelResponse {
            adapter_kind: route.adapter_kind.clone(),
            model_name: route.model_name.clone(),
            output: text,
            truncated,
            ..Default::default()
        })
    }

    async fn run_http_inner(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        prompt: &str,
        allow_retry: bool,
    ) -> anyhow::Result<ModelResponse> {
        self.run_http_completion(
            runtime,
            route,
            rating,
            prompt,
            allow_retry,
            HttpCompletionPath::Initial,
        )
        .await
    }

    async fn run_http_completion(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        prompt: &str,
        allow_retry: bool,
        path: HttpCompletionPath,
    ) -> anyhow::Result<ModelResponse> {
        let agent = http_agent_for_route(runtime, route)?;
        let endpoint = format!(
            "{}/chat/completions",
            agent.config.endpoint.trim_end_matches('/')
        );
        let body = http_completion_body(route, agent, rating, prompt)?;
        let request = || with_provider_headers(self.http_client.post(&endpoint).json(&body), agent);
        let response = if allow_retry {
            send_request_with_retry(request).await?
        } else {
            request().send().await?
        };
        if !response.status().is_success() {
            let status = response.status();
            let error_body = response.text().await.unwrap_or_default();
            return Err(http_completion_error(
                status,
                &endpoint,
                &route.route_name,
                &error_body,
            ));
        }
        let body: serde_json::Value = response.json().await?;
        decode_http_completion(route, agent, &body, path)
    }

    async fn run_planning_http_wire(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        prompt: &str,
        injected_json_mode: bool,
    ) -> Result<ModelResponse, PlanningDispatchFailure> {
        let agent =
            http_agent_for_route(runtime, route).map_err(PlanningDispatchFailure::unsent)?;
        let endpoint = format!(
            "{}/chat/completions",
            agent.config.endpoint.trim_end_matches('/')
        );
        let body = http_completion_body(route, agent, rating, prompt)
            .map_err(PlanningDispatchFailure::unsent)?;
        // A single budget admission may issue one POST. Disable redirect and
        // protocol retries so all further sends return to the admission loop.
        static PLANNING_HTTP_CLIENT: std::sync::LazyLock<reqwest::Client> =
            std::sync::LazyLock::new(|| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .build()
                    .expect("build planning HTTP client")
            });
        let request =
            with_provider_headers(PLANNING_HTTP_CLIENT.post(&endpoint).json(&body), agent)
                .build()
                .map_err(PlanningDispatchFailure::unsent)?;
        let response = PLANNING_HTTP_CLIENT
            .execute(request)
            .await
            .map_err(|error| {
                let delivery = if error.is_connect() || error.is_builder() {
                    DeliveryState::Unsent
                } else {
                    DeliveryState::PossiblySent
                };
                let retry = should_retry_error(&error);
                let mut failure = PlanningDispatchFailure::new(delivery, error);
                if retry {
                    failure.retry = PlanningRetry::Backoff;
                }
                failure
            })?;
        let status = response.status();
        if should_retry_status(status) {
            // The headers suffice to retry. A stalled error body must not block admission.
            return Err(PlanningDispatchFailure {
                delivery: DeliveryState::Responded,
                source: anyhow::anyhow!("HTTP {status} from {endpoint}"),
                retry: PlanningRetry::Backoff,
            });
        }
        if !status.is_success() {
            let error_body = response.text().await.unwrap_or_default();
            let error = http_completion_error(status, &endpoint, &route.route_name, &error_body);
            let retry = if injected_json_mode && is_unsupported_response_format_error(&error) {
                PlanningRetry::WithoutInjectedJsonFormat
            } else {
                PlanningRetry::None
            };
            return Err(PlanningDispatchFailure {
                delivery: DeliveryState::Responded,
                source: error,
                retry,
            });
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(PlanningDispatchFailure::responded)?;
        decode_http_completion(route, agent, &body, HttpCompletionPath::Planning)
            .map_err(PlanningDispatchFailure::responded)
    }

    /// Continue a previous completion that was truncated. Sends the original
    /// system/user exchange plus the partial assistant response, then asks the
    /// model to continue.
    async fn continue_http(
        &self,
        runtime: &RuntimeConfig,
        route: &ModelRoute,
        rating: Option<&str>,
        original_prompt: &str,
        prior_output: &str,
    ) -> anyhow::Result<ModelResponse> {
        let agent = http_agent_for_route(runtime, route)?;
        let endpoint = format!(
            "{}/chat/completions",
            agent.config.endpoint.trim_end_matches('/')
        );
        let system_prompt = system_prompt_for_request(route, rating);
        let mut body = serde_json::json!({
            "model": agent.config.model,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": original_prompt },
                { "role": "assistant", "content": prior_output },
                { "role": "user", "content": "Continue seamlessly from the exact end of your previous message. Do NOT repeat any prior words or sentences; include a leading space or paragraph break if starting a new word or paragraph." }
            ],
            "max_tokens": route.max_tokens,
            "temperature": route.temperature,
            "stream": false,
        });
        if let Some(top_p) = route.top_p {
            body["top_p"] = serde_json::json!(top_p);
        }
        if let Some(seed) = route.seed {
            body["seed"] = serde_json::json!(seed);
        }
        if !route.stop.is_empty() {
            body["stop"] = serde_json::json!(route.stop);
        }
        apply_provider_body_fields(&mut body, route)?;
        let response = send_request_with_retry(|| {
            let mut request = self.http_client.post(&endpoint).json(&body);
            request = with_provider_headers(request, agent);
            request
        })
        .await?;
        if !response.status().is_success() {
            let status = response.status();
            let error_body = response.text().await.unwrap_or_default();
            return Err(http_completion_error(
                status,
                &endpoint,
                &route.route_name,
                &error_body,
            ));
        }
        let resp_body: serde_json::Value = response.json().await?;
        decode_http_completion(route, agent, &resp_body, HttpCompletionPath::Continuation)
    }
}

/// Apply the route's provider-specific request fields. Core request fields are
/// rejected rather than overwritten: config load already validates them, and
/// this guard keeps a directly-constructed route from silently changing the
/// model, prompt, or output cap.
fn apply_provider_body_fields(
    body: &mut serde_json::Value,
    route: &ModelRoute,
) -> anyhow::Result<()> {
    if let Some(effort) = route.reasoning_effort.as_deref() {
        body["reasoning_effort"] = serde_json::json!(effort);
    }
    for (key, value) in &route.extra_body {
        if RESERVED_EXTRA_BODY_KEYS.contains(&key.as_str()) {
            anyhow::bail!("extra_body may not override reserved request field '{key}'");
        }
        body[key] = value.clone();
    }
    Ok(())
}

impl EmbeddingSession {
    fn from_runtime(http_client: reqwest::Client, runtime: &RuntimeConfig) -> Self {
        let backend = configured_embedding_backend(runtime).unwrap_or(EmbeddingBackend::TokenHash);
        Self {
            backend,
            http_client,
        }
    }

    pub(crate) fn version(&self) -> &str {
        match &self.backend {
            EmbeddingBackend::TokenHash => EMBEDDING_VERSION,
            EmbeddingBackend::Http { version, .. } => version,
        }
    }

    pub(crate) async fn embed_text(&self, input: &str) -> anyhow::Result<Vec<f64>> {
        match &self.backend {
            EmbeddingBackend::TokenHash => Ok(embed_text(input)),
            EmbeddingBackend::Http { agent, .. } => {
                run_http_embedding(&self.http_client, agent, input).await
            }
        }
    }
}

pub(crate) async fn send_request_with_retry<F>(
    mut build_request: F,
) -> anyhow::Result<reqwest::Response>
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    for attempt in 0..HTTP_RETRY_ATTEMPTS {
        match build_request().send().await {
            Ok(response) => {
                if should_retry_status(response.status()) && attempt + 1 < HTTP_RETRY_ATTEMPTS {
                    tokio::time::sleep(http_retry_delay(attempt)).await;
                    continue;
                }
                return Ok(response);
            }
            Err(error) => {
                if should_retry_error(&error) && attempt + 1 < HTTP_RETRY_ATTEMPTS {
                    tokio::time::sleep(http_retry_delay(attempt)).await;
                    continue;
                }
                return Err(error.into());
            }
        }
    }

    unreachable!("retry loop always returns or retries");
}

/// Config-level preflight for a single prose-bearing route + rating (no network
/// I/O). Shared by `draft_route_preflight` (route `"draft"`) and the mine
/// fallback ladder (routes `"mine"` / `"review"`). Resolves the rating-aware
/// route, maps it back to its configured agent, and reports the first unmet
/// requirement: no resolvable route, an unset `api_key_env`, or the agent's
/// declared `ratings` not covering the rating (ASCII-lowercase compare). A route
/// that falls back to a built-in local route has no external agent, serves every
/// rating, and is never flagged.
fn route_preflight(runtime: &RuntimeConfig, route_name: &str, rating: &str) -> DraftRoutePreflight {
    let Some(route) = resolve_route(runtime, route_name, Some(rating)) else {
        return DraftRoutePreflight {
            agent_id: None,
            problem: Some(DraftRoutePreflightProblem::Unresolved),
        };
    };
    let Some(agent) = runtime.agents.get(&route.model_name) else {
        return DraftRoutePreflight {
            agent_id: None,
            problem: None,
        };
    };
    let agent_id = Some(agent.config.id.clone());
    if let Some(env_var) = agent.config.api_key_env.as_deref()
        && agent.resolved_api_key.is_none()
    {
        return DraftRoutePreflight {
            agent_id,
            problem: Some(DraftRoutePreflightProblem::MissingApiKey {
                env_var: env_var.to_string(),
            }),
        };
    }
    let rating_norm = rating.trim().to_ascii_lowercase();
    let covered = agent
        .config
        .ratings
        .iter()
        .any(|declared| declared.trim().to_ascii_lowercase() == rating_norm);
    if !covered {
        return DraftRoutePreflight {
            agent_id,
            problem: Some(DraftRoutePreflightProblem::RatingNotCovered),
        };
    }
    DraftRoutePreflight {
        agent_id,
        problem: None,
    }
}

/// Resolve a logical route name + optional rating to a concrete `ModelRoute`.
///
/// Resolution order:
/// 1. If `rating` is `Some`, try `rating_routes[(route, normalized_rating)]`.
/// 2. For an import route with no rating, when `route_import_to_explicit` is
///    enabled, prefer the operator's explicit-cleared offload agent (see
///    [`explicit_offload_route`]) so un-rated manuscript prose honors the
///    explicit offload instead of landing on the default chair.
/// 3. Fall back to `routes[route]` (the default rule for this route).
/// 4. Return `None` if nothing is configured.
fn resolve_route<'r>(
    runtime: &'r RuntimeConfig,
    route_name: &str,
    rating: Option<&str>,
) -> Option<&'r ModelRoute> {
    if let Some(raw_rating) = rating {
        let normalized = raw_rating.trim().to_ascii_lowercase();
        if !normalized.is_empty()
            && let Some(route) = runtime
                .rating_routes
                .get(&(route_name.to_string(), normalized))
        {
            return Some(route);
        }
    }
    // Import routes dispatch with `rating: None` and are exempt from the rating
    // gate, so a rating-based explicit offload never engages for them. When the
    // operator opts in, route them through the explicit-cleared offload agent so
    // a stricter provider (e.g. Qwen) is not handed un-offloaded manuscript prose.
    if rating.is_none()
        && runtime.route_import_to_explicit
        && IMPORT_ROUTES.contains(&route_name)
        && let Some(route) = explicit_offload_route(runtime, route_name)
    {
        return Some(route);
    }
    runtime.routes.get(route_name)
}

/// The explicit-cleared offload target for an import route, when one is
/// configured. Prefers an `import_*`-specific explicit override
/// (`rating_routes[(route, "explicit")]`); otherwise falls back to the agent
/// that serves `draft` at the `explicit` rating — the canonical "where explicit
/// prose goes" binding the operator has already declared. Returns `None` when
/// neither is configured, so the caller falls back to the default chair.
fn explicit_offload_route<'r>(
    runtime: &'r RuntimeConfig,
    route_name: &str,
) -> Option<&'r ModelRoute> {
    runtime
        .rating_routes
        .get(&(route_name.to_string(), "explicit".to_string()))
        .or_else(|| {
            runtime
                .rating_routes
                .get(&("draft".to_string(), "explicit".to_string()))
        })
}

/// Why a prose-bearing route could not be cleared for dispatch (evolution §4
/// rule 2). Distinguishes "there is no route at all" from "the route resolved
/// but its agent is not cleared for this rating" so callers can honest-skip with
/// an accurate, prose-free message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteClearanceError {
    /// No route resolves for `route` (neither a rating override nor a default).
    #[error("no model route resolves for `{route}`")]
    NoRoute { route: String },
    /// The route resolved to `agent_id`, whose declared `ratings` do not cover
    /// `rating`. Names ids only — never any prose.
    #[error(
        "route `{route}` resolved to agent `{agent_id}`, which is not cleared for rating `{rating}`"
    )]
    RatingNotCovered {
        route: String,
        rating: String,
        agent_id: String,
    },
    /// The router's config lock was poisoned by a panicking thread, so the
    /// clearance check could not run. Surfaces through the existing
    /// `?`-into-anyhow path; callers matching on `NoRoute` /
    /// `RatingNotCovered` via `downcast_ref` see this as some other failure,
    /// which is honest — it is neither an unconfigured route nor an
    /// uncleared rating.
    #[error("{lock} poisoned")]
    LockPoisoned { lock: &'static str },
}

/// A production route (`style_analyze`, `style_revise`, `research`) resolved to
/// the built-in local stub because no operator agent is configured for it. The
/// stub refuses to fabricate plausible-shaped output for these routes (live-run
/// bug 6a — a stub `style-analyze-local` profile once merged mock narrator
/// guidance over a project's real voice, and `research-local` echoed prompts
/// back as research). Callers surface this through their existing error paths
/// (style/research tools report it) instead of silently ingesting fabrications.
///
/// Preserved through `anyhow` so callers can `downcast_ref` to distinguish an
/// unconfigured route from a transient model error (which may still degrade to
/// `NeedsReview` rather than failing the whole operation).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no model configured for route '{route}' - configure an agent in .spindle/config.toml")]
pub struct NoModelConfiguredError {
    pub route: String,
}

/// A provider safety classifier refused the completion on content-policy
/// grounds (e.g. Qwen/DashScope data-inspection, OpenAI/Anthropic content
/// policy). Distinct from a transient model error: a refusal is deterministic
/// for this prompt+provider and retrying will not help, so callers honest-skip
/// the affected item (a scene, an import segment) rather than aborting the whole
/// operation or burning retries.
///
/// Preserved through `anyhow` so callers can `downcast_ref` to distinguish a
/// content-policy refusal from a transient failure — the same convention as
/// [`RouteClearanceError`] and [`NoModelConfiguredError`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("provider content-policy refusal on route '{route}' from {endpoint}")]
pub struct ContentPolicyRefusal {
    pub route: String,
    pub endpoint: String,
    /// The provider's error body, trimmed. Carried so an operator can see WHY,
    /// but never includes the prompt/prose that triggered it.
    pub detail: String,
}

/// Error-body substrings that identify a provider safety/content-policy refusal
/// as opposed to an ordinary bad request. Lowercased before matching. Covers
/// OpenAI-compatible (`content policy`, `content_policy`, `content filter`),
/// Anthropic (`sensitive content`), and DashScope/Qwen (`datainspectionfailed`,
/// `data inspection`) wordings.
const CONTENT_POLICY_REFUSAL_MARKERS: &[&str] = &[
    "content policy",
    "content_policy",
    "content filter",
    "content_filter",
    "content moderation",
    "sensitive content",
    "datainspectionfailed",
    "data inspection",
    "responsibleaipolicy",
    "safety system",
];

/// True when an HTTP error body looks like a provider content-policy refusal
/// rather than a generic 4xx. Used by the HTTP adapters to surface a typed
/// [`ContentPolicyRefusal`] callers can honest-skip on.
fn is_content_policy_refusal(error_body: &str) -> bool {
    let lowered = error_body.to_ascii_lowercase();
    CONTENT_POLICY_REFUSAL_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

/// Map a non-success HTTP response from a chat completion into either a typed
/// [`ContentPolicyRefusal`] (when the body looks like a safety refusal) or a
/// generic anyhow error. Keeps the two HTTP adapters consistent.
fn http_completion_error(
    status: reqwest::StatusCode,
    endpoint: &str,
    route: &str,
    error_body: &str,
) -> anyhow::Error {
    if is_content_policy_refusal(error_body) {
        anyhow::Error::new(ContentPolicyRefusal {
            route: route.to_string(),
            endpoint: endpoint.to_string(),
            detail: error_body.trim().chars().take(500).collect(),
        })
    } else {
        anyhow::anyhow!("HTTP {status} from {endpoint}: {error_body}")
    }
}

fn is_unsupported_response_format_error(err: &anyhow::Error) -> bool {
    if err.downcast_ref::<ContentPolicyRefusal>().is_some() {
        return false;
    }
    let msg = err.to_string().to_ascii_lowercase();
    (msg.contains("http 400") || msg.contains("http 422"))
        && (msg.contains("response_format")
            || msg.contains("json_object")
            || msg.contains("unsupported parameter"))
}

/// Rating-gated dispatch chokepoint (evolution §4 rule 2). Wraps
/// [`resolve_route`] and, for a prose-bearing route with a rating supplied,
/// additionally verifies the resolved agent's declared `ratings` list covers
/// the rating (ASCII-lowercase compare — the same normalization as
/// [`draft_route_preflight`](ModelRouter::draft_route_preflight)).
///
/// - Non-prose-bearing routes, or `rating == None`, are a passthrough to
///   `resolve_route` (no clearance check).
/// - A prose-bearing route that resolves to a *built-in local* route (its
///   `model_name` is not a configured agent) serves every rating and is cleared
///   — this is the local-only-deployment path and must never be gated.
///
/// The agent ratings are reachable from the resolved [`ModelRoute`] with no
/// extra threading: `route.model_name` is the agent id, the key into
/// `runtime.agents`, whose `config.ratings` carries the declared list (exactly
/// as `draft_route_preflight` already relies on).
fn resolve_cleared_route<'r>(
    runtime: &'r RuntimeConfig,
    route_name: &str,
    rating: Option<&str>,
) -> Result<&'r ModelRoute, RouteClearanceError> {
    let route =
        resolve_route(runtime, route_name, rating).ok_or_else(|| RouteClearanceError::NoRoute {
            route: route_name.to_string(),
        })?;

    // Clearance check applies only to prose-bearing routes with a rating.
    let Some(raw_rating) = rating else {
        return Ok(route);
    };
    if !PROSE_BEARING_ROUTES.contains(&route_name) {
        return Ok(route);
    }
    let rating_norm = raw_rating.trim().to_ascii_lowercase();
    if rating_norm.is_empty() {
        return Ok(route);
    }

    // A built-in local route (model_name not a configured agent) serves every
    // rating — never gated.
    let Some(agent) = runtime.agents.get(&route.model_name) else {
        return Ok(route);
    };
    let covered = agent
        .config
        .ratings
        .iter()
        .any(|declared| declared.trim().to_ascii_lowercase() == rating_norm);
    if covered {
        Ok(route)
    } else {
        Err(RouteClearanceError::RatingNotCovered {
            route: route_name.to_string(),
            rating: rating_norm,
            agent_id: agent.config.id.clone(),
        })
    }
}

fn normalize_route_rating(rating: &str) -> String {
    rating.trim().to_ascii_lowercase()
}

/// Label the agent a cleared route dispatches to, for the test recording seam
/// (evolution §4 rule 2). A route whose `model_name` matches a configured agent
/// returns that agent id; a built-in local route (no matching configured agent)
/// returns `"builtin:<model_name>"`, so the contract test can distinguish an
/// external cleared agent from the never-gated local adapter.
#[cfg(any(test, feature = "test-support"))]
fn dispatch_agent_label(runtime: &RuntimeConfig, route: &ModelRoute) -> String {
    if runtime.agents.contains_key(&route.model_name) {
        route.model_name.clone()
    } else {
        format!("builtin:{}", route.model_name)
    }
}

fn system_prompt_for_request(route: &ModelRoute, rating: Option<&str>) -> String {
    let mut system_prompt = route.system_prompt.clone();
    let is_explicit = rating
        .map(|value| value.trim().eq_ignore_ascii_case("explicit"))
        .unwrap_or(false);
    // The drafting appendix stays draft-only — instructing a miner/auditor to
    // write on-page adult prose would be wrong. Every other prose-bearing route
    // gets the analysis appendix instead (evolution §4.1 design refinement).
    let appendix = if !is_explicit {
        None
    } else if route.route_name == "draft" {
        Some(EXPLICIT_DRAFT_SYSTEM_APPENDIX)
    } else if PROSE_BEARING_ROUTES.contains(&route.route_name.as_str()) {
        Some(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX)
    } else {
        None
    };
    if let Some(appendix) = appendix
        && !system_prompt.contains(appendix)
    {
        if !system_prompt.trim().is_empty() {
            system_prompt.push_str("\n\n");
        }
        system_prompt.push_str(appendix);
    }
    system_prompt
}

/// Compose the system prompt grok receives via `--system-prompt-override`.
/// Preserve the route and rating instructions. A harness manifest supplies
/// its own scope. Only the default path needs the standalone MCP bootstrap.
fn grok_system_prompt(
    route: &ModelRoute,
    rating: Option<&str>,
    context: Option<&RequestContext>,
) -> String {
    let mut prompt = system_prompt_for_request(route, rating);
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    if let Some(hint) = grok_harness_json_hint(context) {
        prompt.push_str(hint);
        return prompt;
    }
    prompt.push_str(GROK_MCP_USAGE_HINT);
    if let Some(context) = context
        && context.has_spindle_ids()
    {
        prompt.push_str("\n\n");
        prompt.push_str(&format_spindle_context_block(context));
    }
    prompt
}

/// Render the structured Spindle Context block grok reads to bootstrap its
/// MCP session. Emitted as a labeled block of `key: value` lines so grok
/// extracts the IDs verbatim — no parsing of prose.
fn format_spindle_context_block(context: &RequestContext) -> String {
    let mut out = String::from("Spindle Context (required for MCP bootstrap):\n");
    if let Some(project_id) = context.project_id.as_deref() {
        out.push_str(&format!(
            "- project_id: {project_id} (call set_active_project with this id FIRST)\n"
        ));
    }
    if let Some(book_id) = context.book_id.as_deref() {
        out.push_str(&format!("- book_id: {book_id}\n"));
    }
    if let Some(chapter_id) = context.chapter_id.as_deref() {
        out.push_str(&format!("- chapter_id: {chapter_id}\n"));
    }
    if let Some(scene_id) = context.scene_id.as_deref() {
        out.push_str(&format!("- scene_id: {scene_id}\n"));
    }
    out
}

/// Build the prompt grok sees for a continuation. Embeds the original prompt,
/// the prior assistant output, and an explicit "continue where you left off"
/// instruction. Grok's headless single-turn mode has no native concept of
/// resuming a prior assistant message, so the resumption signal lives in the
/// prompt body instead of the OpenAI `messages` array.
fn build_grok_continuation_prompt(
    original_prompt: &str,
    prior_output: &str,
    context: Option<&RequestContext>,
) -> String {
    let remaining = if grok_harness_json_hint(context).is_some() {
        "the missing JSON suffix without restarting the object"
    } else {
        "the continuing prose"
    };
    format!(
        "{original_prompt}\n\n\
         === Prior partial output (resume from here) ===\n\
         {prior_output}\n\
         === End prior output ===\n\n\
         Continue exactly where the prior output stopped. Do not repeat any \
         prior text. Do not add commentary, headers, or section labels — emit \
         only {remaining}."
    )
}

/// Parse the JSON envelope grok writes to stdout under `--output-format json`.
///
/// Discrimination rules:
/// - `{"type": "error", "message": "..."}` → error, surface `message`
/// - any other shape with `text` → success, `truncated = stopReason != "EndTurn"`
/// - missing `text` field → error (envelope shape changed)
/// - non-zero exit without an error envelope → error (defensive)
///
/// Pure function so it can be unit-tested without spawning grok.
fn parse_grok_envelope(stdout: &str, exit_success: bool) -> anyhow::Result<(String, bool)> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        anyhow::bail!("grok CLI returned empty stdout (exit_success={exit_success})");
    }
    let body: serde_json::Value = serde_json::from_str(trimmed)
        .with_context(|| format!("grok stdout was not valid JSON: {trimmed}"))?;
    if body.get("type").and_then(|v| v.as_str()) == Some("error") {
        let message = body
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown grok error");
        anyhow::bail!("grok CLI error: {message}");
    }
    if !exit_success {
        anyhow::bail!(
            "grok CLI exited with non-zero status but envelope had no error field: {trimmed}"
        );
    }
    let text = body
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("grok JSON envelope missing 'text' field: {trimmed}"))?
        .to_string();
    let stop_reason = body
        .get("stopReason")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Ok((text, stop_reason != "EndTurn"))
}

fn should_retry_status(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn should_retry_error(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request()
}

fn http_retry_delay(attempt: usize) -> Duration {
    Duration::from_millis(HTTP_RETRY_BASE_DELAY_MS * (1_u64 << attempt))
}

fn with_provider_headers(
    request: reqwest::RequestBuilder,
    agent: &AgentRuntime,
) -> reqwest::RequestBuilder {
    let Some(api_key) = agent.resolved_api_key.as_deref() else {
        return request;
    };
    match agent.config.provider.as_str() {
        "anthropic" => request
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01"),
        "openrouter" => request
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}"))
            .header("X-Title", "Spindle"),
        _ => request.header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}")),
    }
}

fn http_agent_for_route<'r>(
    runtime: &'r RuntimeConfig,
    route: &ModelRoute,
) -> anyhow::Result<&'r AgentRuntime> {
    if let Some(agent) = runtime.agents.get(&route.model_name) {
        return Ok(agent);
    }

    let Some(rule) = runtime
        .routing_rules
        .iter()
        .find(|rule| rule.route == route.route_name)
    else {
        anyhow::bail!("no configured routing rule for route {}", route.route_name);
    };
    runtime
        .agents
        .get(&rule.agent)
        .ok_or_else(|| anyhow::anyhow!("unknown configured agent: {}", rule.agent))
}

fn configured_embedding_backend(runtime: &RuntimeConfig) -> Option<EmbeddingBackend> {
    let route = runtime.routes.get("embedding")?;
    if route.adapter_kind != "http" {
        return None;
    }

    let rule = runtime
        .routing_rules
        .iter()
        .find(|rule| rule.route == "embedding")?;
    let agent = runtime.agents.get(&rule.agent)?;
    Some(EmbeddingBackend::Http {
        version: embedding_version_for_agent(agent),
        agent: Box::new(agent.clone()),
    })
}

fn embedding_version_for_agent(agent: &AgentRuntime) -> String {
    format!(
        "model-embedding-v1:{}:{}:{}",
        agent.config.provider,
        agent.config.endpoint.trim_end_matches('/'),
        agent.config.model
    )
}

async fn wait_for_model_process(
    cmd: &mut tokio::process::Command,
    stderr: Stdio,
) -> Result<std::process::Output, PlanningDispatchFailure> {
    cmd.stdout(Stdio::piped()).stderr(stderr);
    let child = cmd.spawn().map_err(PlanningDispatchFailure::unsent)?;
    child
        .wait_with_output()
        .await
        .map_err(|error| PlanningDispatchFailure::new(DeliveryState::PossiblySent, error))
}

fn http_completion_body(
    route: &ModelRoute,
    agent: &AgentRuntime,
    rating: Option<&str>,
    prompt: &str,
) -> anyhow::Result<serde_json::Value> {
    let system_prompt = system_prompt_for_request(route, rating);
    let mut body = serde_json::json!({
        "model": agent.config.model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": prompt }
        ],
        "max_tokens": route.max_tokens,
        "temperature": route.temperature,
        "stream": false,
    });
    if let Some(top_p) = route.top_p {
        body["top_p"] = serde_json::json!(top_p);
    }
    if let Some(seed) = route.seed {
        body["seed"] = serde_json::json!(seed);
    }
    if !route.stop.is_empty() {
        body["stop"] = serde_json::json!(route.stop);
    }
    apply_provider_body_fields(&mut body, route)?;
    Ok(body)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HttpCompletionPath {
    Initial,
    InlineReader,
    Acknowledgment,
    Continuation,
    Planning,
}

fn validate_inline_reader_route(route: &ModelRoute) -> Result<(), InlineReaderUnavailable> {
    match route.adapter_kind.as_str() {
        "local" => return Err(InlineReaderUnavailable::LocalStub),
        "http" => {}
        _ => return Err(InlineReaderUnavailable::UnsupportedAdapter),
    }
    // Extra provider fields are otherwise arbitrary. Admit only fields that
    // control sampling or format for the existing plain chat request.
    let text_only_options = route
        .extra_body
        .iter()
        .all(|(key, value)| match key.as_str() {
            "frequency_penalty"
            | "max_completion_tokens"
            | "min_p"
            | "n"
            | "presence_penalty"
            | "repetition_penalty"
            | "seed"
            | "temperature"
            | "top_k"
            | "top_logprobs"
            | "top_p" => value.is_number(),
            "logprobs" => value.is_boolean(),
            "logit_bias" => value
                .as_object()
                .is_some_and(|bias| bias.values().all(serde_json::Value::is_number)),
            "response_format" => matches!(
                value.get("type").and_then(serde_json::Value::as_str),
                Some("text" | "json_object" | "json_schema")
            ),
            "stop" => {
                value.is_string()
                    || value
                        .as_array()
                        .is_some_and(|all| all.iter().all(serde_json::Value::is_string))
            }
            _ => false,
        });
    if !text_only_options {
        return Err(InlineReaderUnavailable::UnsupportedOptions);
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
enum ProseFinish {
    Complete,
    Truncated,
}

#[derive(Debug, thiserror::Error)]
enum ProseFinishError {
    #[error("completion was filtered by the provider")]
    ContentFiltered,
    #[error("provider ended the completion with a tool request")]
    ToolRequested,
    #[error("provider returned an unsupported completion finish reason")]
    Unsupported,
    #[error("provider finished without completion text")]
    Empty,
}

/// Carry reported usage from a received HTTP reply that cannot become a completion.
#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
struct RejectedHttpCompletion {
    reason: ProseFinishError,
    usage: Option<ModelUsage>,
}

fn classify_prose_finish(reason: Option<&str>) -> Result<ProseFinish, ProseFinishError> {
    match reason {
        None | Some("stop") => Ok(ProseFinish::Complete),
        Some("length") => Ok(ProseFinish::Truncated),
        Some("content_filter") => Err(ProseFinishError::ContentFiltered),
        Some("tool_calls" | "function_call") => Err(ProseFinishError::ToolRequested),
        Some(_) => Err(ProseFinishError::Unsupported),
    }
}

fn parse_prose_finish(
    reason: Option<&serde_json::Value>,
    message: Option<&serde_json::Value>,
) -> Result<ProseFinish, ProseFinishError> {
    use serde_json::Value;

    let finish = match reason {
        None | Some(Value::Null) => classify_prose_finish(None),
        Some(Value::String(reason)) => classify_prose_finish(Some(reason)),
        Some(_) => Err(ProseFinishError::Unsupported),
    }?;
    // A tool payload is itself an explicit request, including when a compatible
    // provider omits the finish reason. Empty and null placeholders are allowed.
    if message.is_some_and(|message| {
        let tool_calls = match message.get("tool_calls") {
            None | Some(Value::Null) => false,
            Some(Value::Array(calls)) => !calls.is_empty(),
            Some(_) => true,
        };
        tool_calls || !matches!(message.get("function_call"), None | Some(Value::Null))
    }) {
        return Err(ProseFinishError::ToolRequested);
    }
    Ok(finish)
}

fn decode_http_completion(
    route: &ModelRoute,
    agent: &AgentRuntime,
    body: &serde_json::Value,
    path: HttpCompletionPath,
) -> anyhow::Result<ModelResponse> {
    let first_choice = body
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|choices| choices.first());
    let message = first_choice.and_then(|choice| choice.get("message"));
    let output = message
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| body.get("output").and_then(serde_json::Value::as_str));
    let reason = first_choice
        .and_then(|choice| choice.get("finish_reason"))
        .filter(|reason| !reason.is_null())
        .or_else(|| body.get("finish_reason"));
    let usage = usage::parse_usage(body);
    // Chat completions here deliver text. Tool calls and unsupported states
    // apply to every configured route, regardless of rating clearance.
    let finish = match parse_prose_finish(reason, message) {
        Ok(finish) => finish,
        Err(reason) => {
            let filtered = matches!(reason, ProseFinishError::ContentFiltered);
            let error = anyhow::Error::new(RejectedHttpCompletion { reason, usage });
            return Err(if filtered {
                error.context(ContentPolicyRefusal {
                    route: route.route_name.clone(),
                    endpoint: format!(
                        "{}/chat/completions",
                        agent.config.endpoint.trim_end_matches('/')
                    ),
                    detail: "provider returned finish_reason=content_filter".into(),
                })
            } else {
                error
            });
        }
    };
    // Planning distinguishes absent text from a supplied empty string for its
    // validation and length-repair path. An empty terminal draft is incomplete.
    let missing_required_text = match path {
        HttpCompletionPath::Planning => output.is_none(),
        HttpCompletionPath::Acknowledgment => false,
        HttpCompletionPath::Initial
        | HttpCompletionPath::InlineReader
        | HttpCompletionPath::Continuation => {
            finish == ProseFinish::Complete && output.is_none_or(|text| text.trim().is_empty())
        }
    };
    if missing_required_text {
        return Err(RejectedHttpCompletion {
            reason: ProseFinishError::Empty,
            usage,
        }
        .into());
    }
    Ok(ModelResponse {
        adapter_kind: route.adapter_kind.clone(),
        model_name: route.model_name.clone(),
        provider_model: (path != HttpCompletionPath::Continuation).then(|| {
            body.get("model")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&agent.config.model)
                .to_string()
        }),
        output: output.unwrap_or_default().to_string(),
        truncated: finish == ProseFinish::Truncated,
        usage,
        ..Default::default()
    })
}

async fn run_http_embedding(
    http_client: &reqwest::Client,
    agent: &AgentRuntime,
    input: &str,
) -> anyhow::Result<Vec<f64>> {
    let endpoint = format!("{}/embeddings", agent.config.endpoint.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": agent.config.model,
        "input": input,
        "encoding_format": "float",
    });
    let response = send_request_with_retry(|| {
        let mut request = http_client.post(&endpoint).json(&body);
        request = with_provider_headers(request, agent);
        request
    })
    .await?;
    if !response.status().is_success() {
        let status = response.status();
        let error_body = response.text().await.unwrap_or_default();
        anyhow::bail!("HTTP {status} from {endpoint}: {error_body}");
    }
    let body: serde_json::Value = response.json().await?;
    let embedding = parse_embedding_response(&body)
        .ok_or_else(|| anyhow::anyhow!("embedding response missing vector data"))?;
    if embedding.is_empty() {
        anyhow::bail!("embedding response returned an empty vector");
    }
    Ok(normalize(embedding))
}

fn parse_embedding_response(body: &serde_json::Value) -> Option<Vec<f64>> {
    if let Some(values) = body
        .get("data")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("embedding"))
        .and_then(serde_json::Value::as_array)
        .and_then(|values| parse_embedding_array(values))
    {
        return Some(values);
    }

    body.get("embedding")
        .and_then(serde_json::Value::as_array)
        .and_then(|values| parse_embedding_array(values))
}

fn parse_embedding_array(values: &[serde_json::Value]) -> Option<Vec<f64>> {
    let mut embedding = Vec::with_capacity(values.len());
    for value in values {
        embedding.push(value.as_f64()?);
    }
    Some(embedding)
}

fn extra_body_as_json(table: Option<&toml::Table>) -> BTreeMap<String, serde_json::Value> {
    table
        .into_iter()
        .flat_map(|table| table.iter())
        .filter_map(|(key, value)| {
            serde_json::to_value(value)
                .ok()
                .map(|value| (key.clone(), value))
        })
        .collect()
}

/// Stable digest of the effective provider-specific request fields, used in
/// route cache identities. The values themselves may be sensitive, so only the
/// SHA-256 hex digest enters the identity string.
fn extra_body_digest(extra: &BTreeMap<String, serde_json::Value>) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    // `BTreeMap` iteration (and therefore serialization) is key-ordered.
    match serde_json::to_vec(extra) {
        Ok(bytes) => hasher.update(bytes),
        Err(_) => hasher.update(b"<unserializable>"),
    }
    format!("sha256:{:x}", hasher.finalize())
}

fn runtime_from_loaded_config(
    client: &reqwest::Client,
    config: LoadedAgentConfig,
) -> RuntimeConfig {
    let has_external_agents = !config.agents.is_empty() && !config.routing.is_empty();
    let health_checks_enabled = health_checks_enabled(&config);
    let timeout = health_check_timeout(&config);
    let deep_timeout = deep_check_timeout(&config);
    let agents = config
        .agents
        .iter()
        .map(|agent| {
            (
                agent.id.clone(),
                AgentRuntime {
                    config: agent.clone(),
                    resolved_api_key: agent
                        .api_key_env
                        .as_deref()
                        .and_then(|name| std::env::var(name).ok()),
                    health: if health_checks_enabled {
                        endpoint_health(client, agent, timeout)
                    } else {
                        AgentHealthStatus {
                            checked: false,
                            reachable: true,
                            status_code: None,
                            message: None,
                        }
                    },
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut routes = default_routes();
    let mut rating_routes: BTreeMap<(String, String), ModelRoute> = BTreeMap::new();
    if has_external_agents {
        for rule in &config.routing {
            let Some(agent) = agents.get(&rule.agent) else {
                continue;
            };
            let purpose = rule
                .purpose
                .clone()
                .unwrap_or_else(|| format!("configured route for {}", agent.config.name));
            let reasoning_effort = rule
                .reasoning_effort
                .as_deref()
                .or(agent.config.reasoning_effort.as_deref())
                .map(|effort| effort.trim().to_ascii_lowercase());
            let mut extra_body = extra_body_as_json(agent.config.extra_body.as_ref());
            extra_body.extend(extra_body_as_json(rule.extra_body.as_ref()));
            let resolved = ModelRoute {
                route_name: rule.route.clone(),
                adapter_kind: adapter_kind_for_agent(&agent.config),
                model_name: agent.config.id.clone(),
                system_prompt: rule
                    .system_prompt
                    .clone()
                    .unwrap_or_else(|| purpose.clone()),
                purpose,
                max_tokens: rule.max_tokens,
                temperature: rule.temperature,
                top_p: rule.top_p,
                seed: rule.seed,
                stop: rule.stop.clone(),
                reasoning_effort,
                extra_body,
                // Operator-configured route: NOT a built-in default, so a
                // local-stub agent bound here is an intentional opt-in and the
                // stub serves rather than erroring (live-run bug 6a escape hatch).
                builtin_default: false,
            };
            match rule.rating.as_deref() {
                Some(rating) => {
                    let normalized = rating.trim().to_ascii_lowercase();
                    rating_routes.insert((rule.route.clone(), normalized), resolved);
                }
                None => {
                    routes.insert(rule.route.clone(), resolved);
                }
            }
        }
    }

    RuntimeConfig {
        draft_dispatch_revision: ulid::Ulid::new().to_string(),
        source_path: config.source_path,
        routes,
        rating_routes,
        routing_rules: config.routing,
        agents,
        health_checks_enabled,
        health_check_timeout: timeout,
        deep_check_timeout: deep_timeout,
        route_import_to_explicit: config.route_import_to_explicit,
        config_error: None,
    }
}

fn select_test_agent_route(
    runtime: &RuntimeConfig,
    agent_id: &str,
    route: Option<&str>,
    rating: Option<&str>,
) -> anyhow::Result<String> {
    let matches_rating = |rule: &&RoutingRule| {
        rating.is_some()
            && rule.rating.as_deref().is_some_and(|rule_rating| {
                normalize_route_rating(rule_rating)
                    == normalize_route_rating(rating.unwrap_or_default())
            })
    };
    let matches_route = |rule: &&RoutingRule| route.is_none_or(|route| rule.route == route);

    let selected = runtime
        .routing_rules
        .iter()
        .find(|rule| rule.agent == agent_id && matches_route(rule) && matches_rating(rule))
        .or_else(|| {
            runtime
                .routing_rules
                .iter()
                .find(|rule| rule.agent == agent_id && matches_route(rule) && rule.rating.is_none())
        })
        .or_else(|| {
            runtime
                .routing_rules
                .iter()
                .find(|rule| rule.agent == agent_id && matches_route(rule))
        });

    match (selected, route) {
        (Some(rule), _) => Ok(rule.route.clone()),
        (None, Some(route)) => Err(anyhow::anyhow!(
            "agent {agent_id} is not configured for route {route}"
        )),
        (None, None) => Err(anyhow::anyhow!("unknown agent id: {agent_id}")),
    }
}

fn health_heartbeat_interval() -> Option<Duration> {
    match std::env::var("SPINDLE_HEALTH_CHECK_INTERVAL_MS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(value) => Some(Duration::from_millis(value)),
            Err(_) => Some(Duration::from_millis(HEALTH_HEARTBEAT_INTERVAL_MS)),
        },
        Err(_) => Some(Duration::from_millis(HEALTH_HEARTBEAT_INTERVAL_MS)),
    }
}

fn spawn_health_heartbeat(
    runtime: Weak<RwLock<RuntimeConfig>>,
    generation: Arc<AtomicU64>,
    generation_id: u64,
    client: reqwest::Client,
    interval: Duration,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(interval);
            if generation.load(Ordering::SeqCst) != generation_id {
                break;
            }
            let Some(runtime_handle) = runtime.upgrade() else {
                break;
            };
            refresh_agent_health_once(&runtime_handle, &client, &generation, generation_id);
        }
    });
}

fn refresh_agent_health_once(
    runtime: &Arc<RwLock<RuntimeConfig>>,
    client: &reqwest::Client,
    generation: &Arc<AtomicU64>,
    generation_id: u64,
) {
    // The heartbeat runs on a detached thread with no caller to propagate
    // to, so a poisoned lock ends this pass with a warning. Nothing is
    // recovered: the poison is sticky, and every request path surfaces it
    // as `Err` on its own lock.
    let snapshot = match runtime.read() {
        Ok(snapshot) => snapshot.clone(),
        Err(_) => {
            tracing::warn!("health heartbeat skipped: model router read lock poisoned");
            return;
        }
    };
    if !snapshot.health_checks_enabled {
        return;
    }
    let updated_health = snapshot
        .agents
        .iter()
        .map(|(id, agent)| {
            (
                id.clone(),
                endpoint_health(client, &agent.config, snapshot.health_check_timeout),
            )
        })
        .collect::<Vec<_>>();
    if generation.load(Ordering::SeqCst) != generation_id {
        return;
    }
    let agents_checked = updated_health.len();
    let unhealthy_agents = updated_health
        .iter()
        .filter(|(_, health)| !health.reachable)
        .count();

    let mut runtime = match runtime.write() {
        Ok(runtime) => runtime,
        Err(_) => {
            tracing::warn!("health heartbeat skipped: model router write lock poisoned");
            return;
        }
    };
    if !runtime.health_checks_enabled {
        return;
    }
    for (agent_id, health) in updated_health {
        if let Some(agent) = runtime.agents.get_mut(&agent_id) {
            let previous = agent.health.clone();
            if previous.reachable != health.reachable
                || previous.status_code != health.status_code
                || previous.message != health.message
            {
                if health.reachable {
                    tracing::info!(
                        agent_id = %agent_id,
                        status_code = health.status_code,
                        generation_id,
                        "model route heartbeat marked agent reachable"
                    );
                } else {
                    tracing::warn!(
                        agent_id = %agent_id,
                        status_code = health.status_code,
                        error = health.message.as_deref().unwrap_or(""),
                        generation_id,
                        "model route heartbeat marked agent unreachable"
                    );
                }
            }
            agent.health = health;
        }
    }
    tracing::info!(
        agents_checked,
        unhealthy_agents,
        generation_id,
        "refreshed model route heartbeat"
    );
}

fn endpoint_health(
    client: &reqwest::Client,
    agent: &ConfiguredAgent,
    timeout: std::time::Duration,
) -> AgentHealthStatus {
    let url = format!("{}/models", agent.endpoint.trim_end_matches('/'));
    let client = client.clone();
    let response = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("health check runtime")
            .block_on(async move { client.get(url).timeout(timeout).send().await })
    })
    .join()
    .map_err(|_| anyhow::anyhow!("health check thread panicked"));
    match response {
        Ok(Ok(response)) => AgentHealthStatus {
            checked: true,
            reachable: response.status().is_success(),
            status_code: Some(response.status().as_u16()),
            message: None,
        },
        Ok(Err(error)) => AgentHealthStatus {
            checked: true,
            reachable: false,
            status_code: None,
            message: Some(error.to_string()),
        },
        Err(error) => AgentHealthStatus {
            checked: true,
            reachable: false,
            status_code: None,
            message: Some(error.to_string()),
        },
    }
}

fn adapter_kind_for_agent(agent: &ConfiguredAgent) -> String {
    // `grok-cli` is recognized by provider, not endpoint. The endpoint string
    // for a grok agent holds the binary name or path (e.g. "grok") rather than
    // an HTTP URL.
    if agent.provider == "grok-cli" {
        return "grok".to_string();
    }
    if agent.provider == "cli" {
        return "cli".to_string();
    }
    if agent.endpoint.starts_with("http://") || agent.endpoint.starts_with("https://") {
        "http".to_string()
    } else {
        "local".to_string()
    }
}

/// True when this adapter kind runs a child process that has its own MCP
/// access back to spindle and therefore can pull bible canon on demand.
/// Callers that build prompts for such routes should send a SHORT brief
/// rather than pre-packing context — any inlined canon is wasted tokens.
///
/// This is the generic taxonomy axis the scene-writer skill checks, so a
/// future Codex-CLI / Claude-CLI adapter just needs to be added here once
/// and every caller's prompt-building automatically adapts.
pub fn adapter_pulls_canon_via_mcp(adapter_kind: &str) -> bool {
    matches!(adapter_kind, "grok")
}

/// The closed content-rating vocabulary agent/routing config may reference.
/// Mirrors `spindle_core::models::ContentRating` and the routing-rule
/// `allowed_ratings` set in `agent_config::validate_config`. Kept ASCII so
/// comparisons are plain `to_ascii_lowercase` (closed vocabulary — no Unicode
/// case folding).
const KNOWN_RATINGS: &[&str] = &["general", "teen", "mature", "explicit"];

fn configuration_warnings(config: &LoadedAgentConfig) -> Vec<String> {
    let mut warnings = Vec::new();

    for agent in &config.agents {
        // Missing API-key env var. NEVER include the value — only the name.
        if let Some(name) = agent.api_key_env.as_deref()
            && std::env::var(name).is_err()
        {
            warnings.push(format!(
                "agent {} is missing API key env {}",
                agent.id, name
            ));
        }

        // Rating casing + vocabulary lint. Does not mutate the config.
        for declared in &agent.ratings {
            let normalized = declared.trim().to_ascii_lowercase();
            if declared != &normalized {
                warnings.push(format!(
                    "agent {} rating '{}' is not ascii-lowercase; normalized form is '{}'",
                    agent.id, declared, normalized
                ));
            }
            if !KNOWN_RATINGS.contains(&normalized.as_str()) {
                warnings.push(format!(
                    "agent {} declares unknown rating '{}'; known ratings are {:?}",
                    agent.id, declared, KNOWN_RATINGS
                ));
            }
        }
    }

    // Exact-duplicate routing rules: same (route, agent, normalized rating incl.
    // both-None) triple. A base rule (rating=None) plus a rated override for the
    // same route+agent is valid rating-aware config and must NOT warn — only
    // literal duplicate triples warn, one warning per redundant copy.
    let mut seen_triples: BTreeMap<(String, String, Option<String>), ()> = BTreeMap::new();
    for rule in &config.routing {
        let triple = (
            rule.route.clone(),
            rule.agent.clone(),
            rule.rating
                .as_deref()
                .map(|r| r.trim().to_ascii_lowercase()),
        );
        if seen_triples.insert(triple, ()).is_some() {
            match rule.rating.as_deref() {
                Some(rating) => warnings.push(format!(
                    "duplicate routing rule: route '{}', agent '{}', rating '{}'",
                    rule.route, rule.agent, rating
                )),
                None => warnings.push(format!(
                    "duplicate routing rule: route '{}', agent '{}', no rating",
                    rule.route, rule.agent
                )),
            }
        }
    }

    if health_checks_enabled(config) {
        warnings.push("endpoint health checks are enabled during configuration reload".to_string());
    }

    warnings.extend(import_chair_clearance_advisories(config));

    warnings
}

/// Advisory nudge for the import chair (Item 2). Import routes are NOT rating-
/// gated — content ratings do not exist until analysis runs, and import is a
/// direct operator action on their own manuscript (see [`PROSE_BEARING_ROUTES`]
/// and [`IMPORT_ROUTES`]). So there is nothing to gate; the guard is INFORMED
/// CONFIGURATION.
///
/// Heuristic: when the operator clearly works with explicit content somewhere
/// (ANY configured agent declares the "explicit" rating) but their configured
/// import chair does NOT, warn — advisorily, never an error — that the import
/// chair sees the full manuscript ungated and should be one the operator trusts
/// with explicit content. One warning per distinct uncleared import agent,
/// emitted deterministically. Suppressed entirely when `route_import_to_explicit`
/// is enabled, since import then resolves to the explicit-cleared offload agent
/// and the concern is already addressed.
fn import_chair_clearance_advisories(config: &LoadedAgentConfig) -> Vec<String> {
    use std::collections::BTreeSet;

    // Opt-in offload enabled: import resolves to the explicit-cleared agent, so
    // the tame-default-chair concern no longer applies.
    if config.route_import_to_explicit {
        return Vec::new();
    }

    let declares_explicit = |agent: &ConfiguredAgent| -> bool {
        agent
            .ratings
            .iter()
            .any(|r| r.trim().eq_ignore_ascii_case("explicit"))
    };

    // Is there explicit work anywhere in this config? If not, a tame import
    // chair is fine — no nudge.
    let any_explicit_agent = config.agents.iter().any(declares_explicit);
    if !any_explicit_agent {
        return Vec::new();
    }

    // Distinct agents wired to an import route, in a deterministic order.
    let import_agent_ids: BTreeSet<&str> = config
        .routing
        .iter()
        .filter(|rule| IMPORT_ROUTES.contains(&rule.route.as_str()))
        .map(|rule| rule.agent.as_str())
        .collect();

    import_agent_ids
        .into_iter()
        .filter(|agent_id| {
            // Warn only when the wired import agent exists and is NOT itself
            // explicit-cleared. An unresolvable agent id is a separate config
            // error, not this advisory's concern.
            config
                .agents
                .iter()
                .find(|a| a.id == *agent_id)
                .is_some_and(|a| !declares_explicit(a))
        })
        .map(|agent_id| {
            format!(
                "agent '{agent_id}' serves an import route but is not cleared for explicit \
                 content, while another configured agent is. import routes are not rating-gated \
                 (ratings do not exist until analysis runs); ensure this agent may see your full \
                 manuscript, or set `route_import_to_explicit = true` to route import through your \
                 explicit-cleared offload agent"
            )
        })
        .collect()
}

fn agent_statuses(runtime: &RuntimeConfig) -> Vec<AgentStatusSummary> {
    runtime
        .agents
        .values()
        .map(|agent| AgentStatusSummary {
            id: agent.config.id.clone(),
            name: agent.config.name.clone(),
            provider: agent.config.provider.clone(),
            endpoint: agent.config.endpoint.clone(),
            model: agent.config.model.clone(),
            max_context: agent.config.max_context,
            ratings: agent.config.ratings.clone(),
            quality_tier: agent.config.quality_tier.clone(),
            capabilities: agent.config.capabilities.clone(),
            notes: agent.config.notes.clone(),
            status: if agent.config.api_key_env.is_some() && agent.resolved_api_key.is_none() {
                AgentStatus::MissingApiKey
            } else if agent.health.checked && !agent.health.reachable {
                AgentStatus::Unreachable
            } else {
                AgentStatus::Active
            },
            health: agent.health.clone(),
            route_names: runtime
                .routing_rules
                .iter()
                .filter(|rule| rule.agent == agent.config.id)
                .map(|rule| rule.route.clone())
                .collect(),
        })
        .collect()
}

fn default_routes() -> BTreeMap<String, ModelRoute> {
    [
        ModelRoute {
            route_name: "draft".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "scene-writer-local".to_string(),
            purpose: "scene drafting and alternative synthesis".to_string(),
            system_prompt: "scene drafting and alternative synthesis".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "review".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "dual-persona-local".to_string(),
            purpose: "revision review and quality gates".to_string(),
            system_prompt: "revision review and quality gates".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "research".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "research-local".to_string(),
            purpose: "agent-routed research workflow".to_string(),
            system_prompt: "agent-routed research workflow".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "embedding".to_string(),
            adapter_kind: "local".to_string(),
            model_name: EMBEDDING_VERSION.to_string(),
            purpose: "semantic search embeddings".to_string(),
            system_prompt: "semantic search embeddings".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "import_extract".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "import-extract-local".to_string(),
            purpose: "segment-level import extraction and candidate harvesting".to_string(),
            system_prompt: "segment-level import extraction and candidate harvesting".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "import_synthesize".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "import-synthesize-local".to_string(),
            purpose: "cross-segment import synthesis and dossier assembly".to_string(),
            system_prompt: "cross-segment import synthesis and dossier assembly".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "import_validate".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "import-validate-local".to_string(),
            purpose: "import ambiguity validation and review-item triage".to_string(),
            system_prompt: "import ambiguity validation and review-item triage".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "style_analyze".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "style-analyze-local".to_string(),
            purpose: "extract and synthesize prose style guidelines from local text".to_string(),
            system_prompt: "You are an expert stylometry and literary analysis agent. Analyze prose style and return structured JSON guidance.".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
        ModelRoute {
            route_name: "style_revise".to_string(),
            adapter_kind: "local".to_string(),
            model_name: "style-revise-local".to_string(),
            purpose: "suggest rewrite examples and revision plans matching style profile".to_string(),
            system_prompt: "You are an expert editor and stylometrist. Provide style-aligned rewrite examples and suggestions.".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: true,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        },
    ]
    .into_iter()
    .map(|route| (route.route_name.clone(), route))
    .collect()
}

/// Parse the leaking character id out of the behavioral secret-leak test
/// sentinel `MOCK_SECRET_BEHAVIORAL_LEAK[character:<id>]` embedded in the prompt.
/// The id may itself contain a colon (record ids like `character:abc`), so the
/// scan takes everything between the first `[character:` and its closing `]`.
/// Returns `None` when the plain sentinel or no sentinel is present, so the stub
/// falls through to an empty findings array.
fn extract_mock_behavioral_leak_character(prompt: &str) -> Option<String> {
    const OPEN: &str = "MOCK_SECRET_BEHAVIORAL_LEAK[character:";
    let start = prompt.find(OPEN)? + OPEN.len();
    let rest = &prompt[start..];
    let end = rest.find(']')?;
    let id = rest[..end].trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// Parse the promise id out of the canon-mining test marker
/// `MOCK_CANON_MINE_PROMISE[<id>]` embedded in the prompt. The id itself carries
/// a colon (record ids like `narrative_promise:abc`), so the scan takes
/// everything between the first `[` after the marker and its closing `]`.
/// Returns `None` when the marker is absent or the id is empty, so the stub
/// omits the payoff delta.
fn extract_mock_canon_mine_promise(prompt: &str) -> Option<String> {
    const OPEN: &str = "MOCK_CANON_MINE_PROMISE[";
    let start = prompt.find(OPEN)? + OPEN.len();
    let rest = &prompt[start..];
    let end = rest.find(']')?;
    let id = rest[..end].trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// Parse the target-chapter number out of the replan test marker
/// `MOCK_REPLAN_SYNOPSIS[N]` embedded in a target chapter's synopsis (ADR 0003).
/// The digit run between the brackets is the chapter number the stub emits a
/// synopsis_update + thread_retire for. Returns `None` when the marker is absent
/// or the payload is not a parseable positive integer, so the stub falls through
/// to an empty amendments array.
fn extract_mock_replan_synopsis_chapter(prompt: &str) -> Option<i32> {
    const OPEN: &str = "MOCK_REPLAN_SYNOPSIS[";
    let start = prompt.find(OPEN)? + OPEN.len();
    let rest = &prompt[start..];
    let end = rest.find(']')?;
    rest[..end].trim().parse::<i32>().ok()
}

/// Parse the target-chapter number out of the replan cap-test marker
/// `MOCK_REPLAN_CAP[N]` embedded in a target chapter's synopsis (ADR 0003 D5
/// per-pass cap). The stub emits ten valid synopsis_update amendments for
/// chapter N so the differ can prove it stages only 8 and reports 2 dropped.
/// Returns `None` when the marker is absent or the payload is not a positive
/// integer.
fn extract_mock_replan_cap_chapter(prompt: &str) -> Option<i32> {
    const OPEN: &str = "MOCK_REPLAN_CAP[";
    let start = prompt.find(OPEN)? + OPEN.len();
    let rest = &prompt[start..];
    let end = rest.find(']')?;
    rest[..end].trim().parse::<i32>().ok()
}

/// Extract the first 40 characters of the prior-notes block from a reader-sim
/// prompt (evolution §3.6), for the `MOCK_READER_NOTES_ECHO` memory-flow test
/// sentinel. The service prompt frames the prior notes between the
/// `YOUR PRIOR NOTES:\n` marker and the blank line before `NEXT CHAPTER`; the
/// echo is the first 40 chars of that block (char-safe). Returns an empty string
/// when the marker is absent, so the stub still emits valid JSON.
fn extract_reader_sim_prior_echo(prompt: &str) -> String {
    const MARKER: &str = "YOUR PRIOR NOTES:\n";
    let Some(start) = prompt.find(MARKER) else {
        return String::new();
    };
    let rest = &prompt[start + MARKER.len()..];
    // The prior-notes block ends at the blank line before the next section.
    let block = rest.split("\n\n").next().unwrap_or(rest);
    block.chars().take(40).collect()
}

/// Deterministic, network-free stand-in for a real model.
///
/// Most arms are load-bearing TEST infrastructure: the `review` arm's sentinel
/// branches (temporal/mine/replan/reader-sim/promise/secret/purpose) and the
/// research `MOCK_VAL`/`MOCK_PROSE` fixtures drive the whole deep-check and
/// research test fleet, and the empty-array `review` fallbacks are the honest
/// local-only degradation (no findings, never fabricated prose).
///
/// The PRODUCTION routes `style_analyze`, `style_revise`, and `research`,
/// however, used to emit plausible-shaped fabrications for un-sentineled calls
/// (mock style guidance; a prompt echo). When such a route is the built-in
/// default — i.e. no operator agent is configured (live-run bug 6a) — the stub
/// now returns [`NoModelConfiguredError`] instead. Two escape hatches keep the
/// test fleet green: research honors its `MOCK_` sentinels, and an operator can
/// bind a local-stub agent (`builtin_default = false`) to intentionally serve
/// the stub for a genuinely-local setup.
fn local_completion(route: &ModelRoute, prompt: &str) -> Result<String, NoModelConfiguredError> {
    let compact_prompt = prompt
        .split_whitespace()
        .take(48)
        .collect::<Vec<_>>()
        .join(" ");
    let no_model = || NoModelConfiguredError {
        route: route.route_name.clone(),
    };
    let out = match route.route_name.as_str() {
        "review" => {
            // The intra-scene temporal-coherence deep check (Tier 2) reuses the
            // `review` route. Without a real review model configured, return
            // deterministic structured JSON so the model-backed path is testable
            // and a local-only deployment degrades to no extra findings rather
            // than fabricating prose. A finding is emitted only when the scene
            // carries the test sentinel; otherwise an empty findings array.
            if prompt.contains("canon mining audit") {
                // The canon miner (evolution §3.1) rides the `review` route in
                // local-only deployments (no `mine` route in default_routes).
                // Without a real mine model, return deterministic staged deltas
                // only when the prose carries the test sentinel; otherwise an
                // empty deltas array, so a local-only run degrades to no
                // proposals rather than fabricating canon.
                if prompt.contains("MOCK_CANON_MINE_DISCARD") {
                    // Discard fixture: one valid canonical_fact (evidence in
                    // prose), one unknown class, and one fabricated-evidence
                    // delta whose quote is NOT in the prose. The miner stages the
                    // first and discards the other two.
                    r#"{"deltas":[
                        {"delta_class":"canonical_fact","target_id":null,"confidence":"high","evidence":"MOCK_CANON_MINE_DISCARD","payload":{"subject_table":"character","predicate":"mood","value_text":"tense"}},
                        {"delta_class":"totally_made_up_class","target_id":null,"confidence":"high","evidence":"MOCK_CANON_MINE_DISCARD","payload":{}},
                        {"delta_class":"canonical_fact","target_id":null,"confidence":"high","evidence":"a quote that never appears in the prose at all","payload":{"subject_table":"character","predicate":"hidden","value_text":"x"}}
                    ]}"#
                        .to_string()
                } else if prompt.contains("MOCK_CANON_MINE") {
                    let fact_delta = r#"{"delta_class":"canonical_fact","target_id":null,"confidence":"high","evidence":"MOCK_CANON_MINE","payload":{"subject_table":"character","subject_id":null,"predicate":"eye_color","value_text":"grey"}}"#;
                    match extract_mock_canon_mine_promise(prompt) {
                        Some(promise_id) => format!(
                            r#"{{"deltas":[{fact_delta},{{"delta_class":"promise_payoff_candidate","target_id":"{promise_id}","confidence":"medium","evidence":"MOCK_CANON_MINE","payload":{{"narrative_promise_id":"{promise_id}","proposed_status":"paid_off"}}}}]}}"#
                        ),
                        None => format!(r#"{{"deltas":[{fact_delta}]}}"#),
                    }
                } else {
                    r#"{"deltas":[]}"#.to_string()
                }
            } else if prompt.contains("outline replanning audit") {
                // The replan differ (evolution §3.5, ADR 0003) rides the `review`
                // route in local-only deployments (no `replan` route in
                // default_routes, so the ladder falls to this stub). Without a
                // real replan model, return deterministic staged amendments only
                // when a target synopsis carries a test sentinel; otherwise an
                // empty amendments array, so a local-only run degrades to no
                // proposals rather than fabricating outline edits.
                //
                // The route is non-prose-bearing (summaries + metadata only —
                // ADR D5), so no rating gate applies here. Sentinels compose
                // additively so a happy pass can carry discard-path fuel in the
                // SAME response (the differ stages survivors, counts the rest).
                if let Some(n) = extract_mock_replan_cap_chapter(prompt) {
                    // Cap fixture: ten valid synopsis_update amendments for
                    // chapter N. The differ stages the first 8 and reports 2
                    // dropped (ADR D5 per-pass cap). Kept exclusive so the count
                    // is exactly ten.
                    let items: Vec<String> = (0..10)
                        .map(|i| {
                            format!(
                                r#"{{"amendment_class":"synopsis_update","target_chapter":{n},"confidence":"medium","rationale":"cap item {i}","payload":{{"synopsis":"revised synopsis {i}"}}}}"#
                            )
                        })
                        .collect();
                    format!(r#"{{"amendments":[{}]}}"#, items.join(","))
                } else {
                    let mut items: Vec<String> = Vec::new();
                    if let Some(n) = extract_mock_replan_synopsis_chapter(prompt) {
                        // Happy fixture: one synopsis_update + one thread_retire
                        // for chapter N, both with fabricated-but-valid payloads.
                        items.push(format!(
                            r#"{{"amendment_class":"synopsis_update","target_chapter":{n},"confidence":"high","rationale":"chapter {n} synopsis now trails the realized siege resolution","payload":{{"synopsis":"The gate has already fallen; the chapter opens on the aftermath."}}}}"#
                        ));
                        items.push(format!(
                            r#"{{"amendment_class":"thread_retire","target_chapter":{n},"confidence":"medium","rationale":"the siege conflict resolved in the source chapter and no longer belongs to chapter {n}","payload":{{"kind":"conflict","id":"conflict:siege"}}}}"#
                        ));
                    }
                    if prompt.contains("MOCK_REPLAN_BAD") {
                        // Discard fixture: one unknown class + one with empty
                        // rationale. Both are discarded by the differ's
                        // validation, so they only ever grow discarded_count.
                        items.push(
                            r#"{"amendment_class":"totally_made_up_class","target_chapter":5,"confidence":"high","rationale":"reason","payload":{}}"#
                                .to_string(),
                        );
                        items.push(
                            r#"{"amendment_class":"synopsis_update","target_chapter":5,"confidence":"high","rationale":"   ","payload":{"synopsis":"x"}}"#
                                .to_string(),
                        );
                    }
                    format!(r#"{{"amendments":[{}]}}"#, items.join(","))
                }
            } else if prompt.contains("intra-scene temporal-coherence audit") {
                if prompt.contains("MOCK_TEMPORAL_JUMP") {
                    r#"{"findings":[{"severity":"warning","message":"the scene skips from afternoon over a long, unrendered span into deep night with no transition beat or scene break","evidence":"MOCK_TEMPORAL_JUMP"}]}"#
                        .to_string()
                } else {
                    r#"{"findings":[]}"#.to_string()
                }
            } else if prompt.contains("narrative promise payoff audit") {
                // The promise-payoff deep check (T-106) also rides the `review`
                // route. Emit a single positive match only when the scoped prose
                // carries the test sentinel; otherwise an empty findings array,
                // so a local-only deployment degrades to no proposals.
                if prompt.contains("MOCK_PROMISE_PAYOFF") {
                    r#"{"matches":[{"paid_off":true,"scene_ref":"scene 1","evidence":"MOCK_PROMISE_PAYOFF"}]}"#
                        .to_string()
                } else {
                    r#"{"matches":[]}"#.to_string()
                }
            } else if prompt.contains("secret knowledge leak audit") {
                // The behavioral secret-leak deep check (design §2.4, Item 5)
                // also rides the `review` route. Emit a single finding only when
                // the prose carries the sentinel; the sentinel EMBEDS the leaking
                // character id (MOCK_SECRET_BEHAVIORAL_LEAK[character:<id>]) so
                // the stub echoes a real present id back — the caller then
                // discards any id that is not a present out-of-circle character.
                if let Some(id) = extract_mock_behavioral_leak_character(prompt) {
                    format!(
                        r#"{{"findings":[{{"character_id":"{id}","severity":"warning","description":"conspicuously avoids a place only a knower would avoid","evidence":"MOCK_SECRET_BEHAVIORAL_LEAK"}}]}}"#
                    )
                } else {
                    r#"{"findings":[]}"#.to_string()
                }
            } else if prompt.contains("scene purpose fulfillment audit") {
                // The scene-purpose fulfillment deep check (evolution §3.6) also
                // rides the `review` route. Report the scene as NOT fulfilling
                // its planned purpose only when the prose carries the sentinel;
                // otherwise report it as fulfilled, so a local-only deployment
                // degrades to no findings rather than fabricating drift.
                if prompt.contains("MOCK_PURPOSE_UNFULFILLED") {
                    r#"{"fulfilled":false,"assessment":"the scene establishes comfort where the plan demanded rupture","evidence":"MOCK_PURPOSE_UNFULFILLED"}"#
                        .to_string()
                } else {
                    r#"{"fulfilled":true,"assessment":"the scene delivers its planned purpose","evidence":""}"#
                        .to_string()
                }
            } else if prompt.contains("cumulative reader simulation") {
                // The cumulative reader-sim pass (evolution §3.6) rides the
                // `review` route in local-only deployments (`reader_sim` is not
                // in default_routes, so the ladder falls to this stub). Two test
                // sentinels drive deterministic outcomes; everything else reads
                // as an engaged reader with no concerns.
                if prompt.contains("MOCK_READER_DIP") {
                    // Engagement dip + one warning concern about a retread — the
                    // craft signal the reader-sim is designed to surface.
                    r#"{"engagement":"dipping","notes":"The reader felt the second market scene retread the first.","concerns":[{"severity":"warning","description":"the second market scene retreads the first"}]}"#
                        .to_string()
                } else if prompt.contains("MOCK_READER_NOTES_ECHO") {
                    // Prove memory flow: echo the first 40 chars of the prior-
                    // notes block back inside the reader's new notes with a
                    // `PRIOR:` marker. A test that finds PRIOR:<first 40 chars>
                    // in the landed notes has proven the prior notes reached the
                    // model.
                    let echo = extract_reader_sim_prior_echo(prompt);
                    format!(
                        r#"{{"engagement":"steady","notes":"The reader stays with the story. PRIOR:{echo}","concerns":[]}}"#
                    )
                } else {
                    r#"{"engagement":"high","notes":"The reader is fully engaged.","concerns":[]}"#
                        .to_string()
                }
            } else {
                format!("Literary critic and craft technician both reviewed: {compact_prompt}")
            }
        }
        "draft" => format!("Local drafting adapter synthesized: {compact_prompt}"),
        "research" => {
            if prompt.contains("MOCK_VAL") {
                r#"{
  "summary": "Mock research summary",
  "sources": [
    {
      "title": "Mock Source",
      "source_type": "book",
      "reliability": "high",
      "tags": ["mock-tag"]
    }
  ],
  "notes": [
    {
      "source_index": 0,
      "note": "Mock note",
      "tags": ["mock-tag"]
    }
  ],
  "claims": [
    {
      "note_index": 0,
      "claim": "Mock claim",
      "confidence": "verified",
      "tags": ["mock-tag"]
    }
  ],
  "tags": ["mock-tag"],
  "uncertainty_level": "low"
}"#
                .to_string()
            } else if prompt.contains("MOCK_PROSE") {
                r#"{
  "summary": "Mock prose summary",
  "sources": [],
  "notes": [],
  "claims": [
    {
      "claim": "\"Hello,\" she said to the researcher.",
      "confidence": "verified",
      "tags": ["mock-tag"]
    }
  ],
  "tags": ["mock-tag"]
}"#
                .to_string()
            } else {
                // Bug 6a: the research stub used to echo the prompt back as
                // plausible research output. With no recognized `MOCK_` fixture
                // sentinel there is no real research model to serve, so error
                // instead of fabricating — this fails research_query/ingest
                // honestly rather than persisting an echo as a claim.
                return Err(no_model());
            }
        }
        "import_extract" => format!("Local import extraction adapter harvested: {compact_prompt}"),
        "import_synthesize" => {
            format!("Local import synthesis adapter assembled: {compact_prompt}")
        }
        "import_validate" => format!("Local import validation adapter triaged: {compact_prompt}"),
        // Bug 6a: an UNCONFIGURED style_analyze route (built-in default) must not
        // fabricate a style profile — the stub's mock guidance once merged over
        // a project's real narrator voice. Error instead; an operator who binds a
        // local-stub agent (builtin_default = false) still gets the mock for
        // genuinely-local test/dev setups.
        "style_analyze" if route.builtin_default => return Err(no_model()),
        // Test sentinel: a corpus carrying this marker makes the stub return
        // unparseable guidance (echoing the marker so the one-shot repair
        // prompt, which embeds the prior response, also fails). This exercises
        // the create-from-markdown "guidance came back empty/unusable → fail
        // loudly" path end to end without a real model.
        "style_analyze" if prompt.contains("[SPINDLE_TEST:EMPTY_STYLE_GUIDANCE]") => {
            "[SPINDLE_TEST:EMPTY_STYLE_GUIDANCE] this is not valid JSON".to_string()
        }
        "style_analyze" => r#"{
  "summary": "Mock style profile guidance summary",
  "pov": "third_person_close",
  "tense": "past",
  "narrator_distance": "close",
  "narrator_voice": {
    "comedy_density": "none",
    "pacing_feel": "contemplative",
    "interiority_ratio": "heavy interiority",
    "emotional_register": "brooding-and-reflective",
    "chapter_ending_style": "resolution",
    "notes": ["Note 1", "Note 2"]
  },
  "pacing": ["Slow, reflective pacing"],
  "paragraphing": ["Dense paragraphs"],
  "sentence_rhythm": ["Varied sentence lengths"],
  "diction": ["Formal, literary diction"],
  "dialogue": ["Minimal, meaningful dialogue"],
  "exposition": ["Heavy exposition"],
  "interiority": ["Heavy focus on inner thoughts"],
  "humor_or_tension": ["Low humor, subtle tension"],
  "scene_structure": ["Traditional structure"],
  "do_rules": ["Do use sensory details", "Do maintain close POV"],
  "avoid_rules": ["Avoid modern slang", "Avoid abrupt perspective shifts"],
  "prompt_snippet": "Write in a contemplative past-tense close-POV style."
}"#
        .to_string(),
        // Bug 6a: an UNCONFIGURED style_revise route (built-in default) must not
        // fabricate revision examples. Error; a configured local-stub agent still
        // serves (builtin_default = false).
        "style_revise" if route.builtin_default => return Err(no_model()),
        "style_revise" => {
            if prompt.contains("Return ONLY the revised text") {
                if let Some(start) = prompt.find("Prose to Revise:\n") {
                    let rest = &prompt[start + "Prose to Revise:\n".len()..];
                    let end = rest.find("\n\nInstructions:").unwrap_or(rest.len());
                    let original = rest[..end].trim();
                    if original.contains("This is a remarkably long sentence that triggers drift.")
                    {
                        "This is a short sentence. It does not trigger drift.".to_string()
                    } else if original.is_empty() {
                        "Revised empty scene.".to_string()
                    } else {
                        format!("{} (revised)", original)
                    }
                } else {
                    "Mock revised prose.".to_string()
                }
            } else {
                r#"[
  {
    "original_prose": "She went to the store. She bought some milk. She was happy.",
    "revised_prose": "Walking down the dusty aisle, she grabbed the cool glass bottle of milk, a small smile softening her face.",
    "explanation": "Combined short, choppy sentences into a more fluid narrative with sensory details to match the contemplative, close-POV style."
  }
]"#
                .to_string()
            }
        }
        "plan" | "outline" => return Err(no_model()),
        _ => compact_prompt,
    };
    Ok(out)
}

fn token_counts(tokens: Vec<String>) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for token in tokens {
        *counts.entry(token).or_insert(0) += 1;
    }
    counts
}

fn hash_token(token: &str) -> usize {
    let mut value: usize = 2166136261;
    for byte in token.bytes() {
        value ^= usize::from(byte);
        value = value.wrapping_mul(16777619);
    }
    value
}

fn normalize(mut vector: Vec<f64>) -> Vec<f64> {
    let magnitude = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    if magnitude == 0.0 {
        return vector;
    }
    for value in &mut vector {
        *value /= magnitude;
    }
    vector
}

#[cfg(test)]
mod tests {
    mod generation_lineage;
    mod ledger_acceptance;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread;

    use super::*;

    #[test]
    fn behavioral_leak_sentinel_extracts_record_id_with_colon() {
        // Record ids carry a colon; the whole span before `]` is the id.
        assert_eq!(
            extract_mock_behavioral_leak_character(
                "prose MOCK_SECRET_BEHAVIORAL_LEAK[character:character:bran99] more"
            )
            .as_deref(),
            Some("character:bran99")
        );
        // Plain sentinel (no embedded id) and absent sentinel both yield None.
        assert_eq!(
            extract_mock_behavioral_leak_character("MOCK_SECRET_BEHAVIORAL_LEAK[character:]"),
            None
        );
        assert_eq!(
            extract_mock_behavioral_leak_character("no sentinel here"),
            None
        );
    }

    fn health_env_lock() -> &'static tokio::sync::Mutex<()> {
        static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    #[test]
    fn canon_mine_marker_parses_promise_id_with_colon() {
        // The promise-id marker echoes a real record id (which carries a colon).
        assert_eq!(
            extract_mock_canon_mine_promise(
                "prose MOCK_CANON_MINE MOCK_CANON_MINE_PROMISE[narrative_promise:abc] tail"
            )
            .as_deref(),
            Some("narrative_promise:abc")
        );
        // Empty id and absent marker both yield None.
        assert_eq!(
            extract_mock_canon_mine_promise("MOCK_CANON_MINE_PROMISE[]"),
            None
        );
        assert_eq!(extract_mock_canon_mine_promise("no marker"), None);
    }

    #[test]
    fn replan_markers_parse_chapter_number_and_tolerate_absent_or_garbled() {
        assert_eq!(
            extract_mock_replan_synopsis_chapter(
                "outline replanning audit MOCK_REPLAN_SYNOPSIS[5] tail"
            ),
            Some(5)
        );
        assert_eq!(
            extract_mock_replan_cap_chapter("MOCK_REPLAN_CAP[12] tail"),
            Some(12)
        );
        // Absent marker and non-integer payload both yield None.
        assert_eq!(extract_mock_replan_synopsis_chapter("no marker"), None);
        assert_eq!(
            extract_mock_replan_synopsis_chapter("MOCK_REPLAN_SYNOPSIS[abc]"),
            None
        );
        assert_eq!(extract_mock_replan_cap_chapter("no marker"), None);
    }

    #[tokio::test]
    async fn canon_mine_stub_returns_deltas_only_with_sentinel() {
        let router = ModelRouter::local_only();
        // With the mining-audit header but no sentinel: empty deltas.
        let empty = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "canon mining audit\nScene prose without sentinel.".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        assert_eq!(empty.output, r#"{"deltas":[]}"#);

        // With the sentinel AND a promise marker: canonical_fact + payoff delta.
        let with_sentinel = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "canon mining audit\nMOCK_CANON_MINE \
                         MOCK_CANON_MINE_PROMISE[narrative_promise:p1] appears here."
                    .to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        let parsed: serde_json::Value =
            serde_json::from_str(&with_sentinel.output).expect("stub emits valid JSON");
        let deltas = parsed["deltas"].as_array().expect("deltas array");
        assert_eq!(deltas.len(), 2);
        assert_eq!(deltas[0]["delta_class"], "canonical_fact");
        assert_eq!(deltas[0]["evidence"], "MOCK_CANON_MINE");
        assert_eq!(deltas[1]["delta_class"], "promise_payoff_candidate");
        assert_eq!(deltas[1]["target_id"], "narrative_promise:p1");

        // Sentinel but NO promise marker: only the canonical_fact delta.
        let no_promise = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "canon mining audit\nMOCK_CANON_MINE only.".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        let parsed: serde_json::Value =
            serde_json::from_str(&no_promise.output).expect("stub emits valid JSON");
        assert_eq!(parsed["deltas"].as_array().expect("deltas").len(), 1);
    }

    #[tokio::test]
    async fn reader_sim_local_stub_honors_sentinels_and_echoes_prior_notes() {
        // R4: reader_sim falls back to the `review` route's local stub (it is not
        // in default_routes). MOCK_READER_DIP → dipping + one warning concern;
        // MOCK_READER_NOTES_ECHO → steady + notes echoing the first 40 chars of
        // the prior-notes block (proving memory flow); neither → high, no
        // concerns.
        let router = ModelRouter::local_only();

        // Neither sentinel: high engagement, no concerns.
        let plain = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "cumulative reader simulation\nYOUR PRIOR NOTES:\n(none)\n\nNEXT CHAPTER:\nplain prose"
                    .to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        let parsed: serde_json::Value = serde_json::from_str(&plain.output).unwrap();
        assert_eq!(parsed["engagement"], "high");
        assert_eq!(parsed["concerns"].as_array().unwrap().len(), 0);

        // DIP sentinel: dipping + one warning concern about the retread.
        let dip = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "cumulative reader simulation\nYOUR PRIOR NOTES:\n(none)\n\nNEXT CHAPTER:\nMOCK_READER_DIP the market again"
                    .to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        let parsed: serde_json::Value = serde_json::from_str(&dip.output).unwrap();
        assert_eq!(parsed["engagement"], "dipping");
        let concerns = parsed["concerns"].as_array().unwrap();
        assert_eq!(concerns.len(), 1);
        assert_eq!(concerns[0]["severity"], "warning");
        assert_eq!(
            concerns[0]["description"],
            "the second market scene retreads the first"
        );

        // NOTES_ECHO sentinel: steady + notes echo the first 40 chars of the
        // prior-notes block with a PRIOR: marker.
        let prior = "Chapter 1 landed; the reader trusts the narrator fully.";
        let echo = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: format!(
                    "cumulative reader simulation\nYOUR PRIOR NOTES:\n{prior}\n\nNEXT CHAPTER:\nMOCK_READER_NOTES_ECHO more prose"
                ),
                rating: None,
                context: None,
            })
            .await
            .expect("local review route works");
        let parsed: serde_json::Value = serde_json::from_str(&echo.output).unwrap();
        assert_eq!(parsed["engagement"], "steady");
        let notes = parsed["notes"].as_str().unwrap();
        let expected: String = prior.chars().take(40).collect();
        assert!(
            notes.contains(&format!("PRIOR:{expected}")),
            "notes must echo PRIOR:<first 40 chars of prior notes>: {notes}"
        );
    }

    #[test]
    fn reader_sim_prior_echo_extracts_first_40_chars_and_tolerates_missing_marker() {
        // The echo is the first 40 chars of the prior-notes block; absence of the
        // marker yields an empty string (the stub still emits valid JSON).
        let prompt = "cumulative reader simulation\nYOUR PRIOR NOTES:\nabcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH\n\nNEXT CHAPTER:\nx";
        assert_eq!(
            extract_reader_sim_prior_echo(prompt),
            "abcdefghijklmnopqrstuvwxyz0123456789ABCD"
        );
        assert_eq!(extract_reader_sim_prior_echo("no marker here"), "");
    }

    #[test]
    fn embedding_prefers_related_queries() {
        let military = embed_text("loyal border regiment military garrison");
        let query = embed_text("military border soldiers");
        let romance = embed_text("forbidden romance ballroom dance");

        assert!(cosine_similarity(&military, &query) > cosine_similarity(&romance, &query));
    }

    #[tokio::test]
    async fn local_router_exposes_default_routes() {
        let router = ModelRouter::local_only();
        let output = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "Check this scene for prose drag".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("local route works");

        assert_eq!(output.adapter_kind, "local");
        assert!(output.output.contains("reviewed"));
        assert_eq!(router.list_routes().expect("list routes").len(), 9);
    }

    #[tokio::test]
    async fn embedding_route_defaults_to_token_hash_when_unconfigured() {
        let router = ModelRouter::local_only();

        assert_eq!(
            router.embedding_version().expect("embedding version"),
            EMBEDDING_VERSION
        );
        assert_eq!(
            router
                .embed_text("loyal border regiment")
                .await
                .expect("default embedding"),
            embed_text("loyal border regiment")
        );
    }

    #[test]
    fn configured_routes_override_default_routes() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "external-draft"
name = "External Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[routing]]
route = "draft"
agent = "external-draft"
max_tokens = 1200
temperature = 0.7
stop = ["###"]
"####,
        )
        .expect("write config");

        let configured = router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");
        assert_eq!(configured.agents_loaded, 1);
        assert_eq!(configured.routing_rules_loaded, 1);
        assert!(!configured.health_checks_enabled);

        let routes = router.list_routes().expect("list routes");
        let draft = routes
            .iter()
            .find(|route| route.route_name == "draft")
            .expect("draft route");
        assert_eq!(draft.adapter_kind, "http");
        assert_eq!(draft.model_name, "external-draft");
        assert_eq!(draft.max_tokens, Some(1200));
        assert_eq!(draft.temperature, Some(0.7));
        assert_eq!(draft.stop, vec!["###"]);
    }

    #[test]
    fn rating_aware_routing_resolves_explicit_to_override_agent() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "default-draft"
name = "Default Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[agents]]
id = "uncensored"
name = "Uncensored Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11435/v1"
model = "uncensored-large"
ratings = ["safe", "mature", "explicit"]

[[routing]]
route = "draft"
agent = "default-draft"

[[routing]]
route = "draft"
agent = "uncensored"
rating = "explicit"
"####,
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let runtime = router.runtime.read().unwrap().clone();

        // Explicit rating must pick the override agent.
        let explicit_route =
            resolve_route(&runtime, "draft", Some("explicit")).expect("explicit route");
        assert_eq!(explicit_route.model_name, "uncensored");

        // Mature falls back to the default rule (no per-rating override).
        let mature_route =
            resolve_route(&runtime, "draft", Some("mature")).expect("mature falls back");
        assert_eq!(mature_route.model_name, "default-draft");

        // No rating context also falls back to the default rule.
        let none_route = resolve_route(&runtime, "draft", None).expect("default route");
        assert_eq!(none_route.model_name, "default-draft");
    }

    #[test]
    fn test_agent_route_selection_allows_shared_agents_when_route_is_explicit() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "grok-local"
name = "Grok Local"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "grok-local"

[[routing]]
route = "research"
agent = "grok-local"

[[routing]]
route = "draft"
agent = "grok-local"
"####,
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let runtime = router.runtime.read().unwrap().clone();

        assert_eq!(
            select_test_agent_route(&runtime, "grok-local", Some("draft"), None)
                .expect("draft route"),
            "draft"
        );
        assert_eq!(
            select_test_agent_route(&runtime, "grok-local", Some("research"), None)
                .expect("research route"),
            "research"
        );
    }

    #[test]
    fn rating_aware_routing_is_backward_compatible_with_single_rule_configs() {
        // A spindle.toml that has only a default rule (no `rating` field on
        // any [[routing]] block) must continue to resolve as before.
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "default-draft"
name = "Default Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[routing]]
route = "draft"
agent = "default-draft"
"####,
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let runtime = router.runtime.read().unwrap().clone();

        // Even with a rating context, the default rule applies because no
        // override exists.
        let route =
            resolve_route(&runtime, "draft", Some("explicit")).expect("default still resolves");
        assert_eq!(route.model_name, "default-draft");
    }

    #[test]
    fn resolved_route_identity_tracks_effective_extra_body_without_leaking_values() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        let identity = |agent_extra: &str, route_extra: &str| -> String {
            std::fs::write(
                &config_path,
                format!(
                    r####"
[health_check]
enabled = false

[[agents]]
id = "shared"
name = "Shared"
provider = "openai-compatible"
endpoint = "http://localhost:1/v1"
model = "test-model"
extra_body = {agent_extra}

[[routing]]
route = "draft"
agent = "shared"

[routing.extra_body]
{route_extra}
"####
                ),
            )
            .expect("write config");
            router
                .configure(Some(&config_path.display().to_string()))
                .expect("configure router");
            router
                .resolved_route_identity("draft", None)
                .expect("identity")
                .expect("configured route")
        };

        let base = identity(
            r#"{ top_k = 10, api_key = "sk-secret-value" }"#,
            r#"service_tier = "priority""#,
        );
        let same = identity(
            r#"{ top_k = 10, api_key = "sk-secret-value" }"#,
            r#"service_tier = "priority""#,
        );
        assert_eq!(base, same, "identity must be stable for unchanged config");

        let agent_changed = identity(
            r#"{ top_k = 11, api_key = "sk-secret-value" }"#,
            r#"service_tier = "priority""#,
        );
        assert_ne!(
            base, agent_changed,
            "agent-level extra_body changes must invalidate the route identity"
        );

        let route_changed = identity(
            r#"{ top_k = 10, api_key = "sk-secret-value" }"#,
            r#"service_tier = "standard""#,
        );
        assert_ne!(
            base, route_changed,
            "route-level extra_body changes must invalidate the route identity"
        );

        assert!(
            !base.contains("sk-secret-value")
                && !base.contains("priority")
                && !base.contains("top_k"),
            "cache identity must carry only the extra_body digest: {base}"
        );
    }

    fn planning_binding_with_extra_body(extra_body: &str) -> PlanningBackendBinding {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("spindle.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "gateway"
name = "Gateway"
provider = "openai-compatible"
endpoint = "http://localhost:1/v1"
model = "fixture-planner"
[[routing]]
route = "plan"
agent = "gateway"
[routing.extra_body]
{extra_body}
"#
            ),
        )
        .unwrap();
        router.configure(config.to_str()).unwrap();
        router
            .planning_backend_preflight("plan", false, None)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn planning_binding_accepts_documented_sampling_fields_in_extra_body() {
        let before = planning_binding_with_extra_body("");
        let incompatible = [
            "top_k = 40",
            "temperature = 0.5",
            "top_p = 0.95",
            "seed = -1",
            r#"stop = ["END", "DONE"]"#,
        ]
        .into_iter()
        .filter(|sampling| before != planning_binding_with_extra_body(sampling))
        .collect::<Vec<_>>();
        assert_eq!(incompatible, Vec::<&str>::new());
    }

    #[test]
    fn planning_binding_compares_opaque_extra_body_fields() {
        for (before, after) in [
            (r#"deployment = "first""#, r#"deployment = "second""#),
            ("provider = { top_k = 1 }", "provider = { top_k = 2 }"),
            (
                r#"top_k = { route = "first" }"#,
                r#"top_k = { route = "second" }"#,
            ),
        ] {
            assert_ne!(
                planning_binding_with_extra_body(before),
                planning_binding_with_extra_body(after),
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deep_check_timeout_terminates_cli_child() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("temp dir");
        let pid_path = temp.path().join("child.pid");
        let script_path = temp.path().join("slow-review.sh");
        std::fs::write(
            &script_path,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
                pid_path.display()
            ),
        )
        .expect("write script");
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod script");

        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[deep_check]
timeout_ms = 5000

[[agents]]
id = "cli-review"
name = "CLI Review"
provider = "cli"
endpoint = "{}"
model = "cli-model"
ratings = ["general", "teen", "mature", "explicit"]

[[routing]]
route = "review"
agent = "cli-review"
"####,
                script_path.display()
            ),
        )
        .expect("write config");

        let router = ModelRouter::local_only();
        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        // Start the real command before advancing its deadline. The blocking
        // PID observer keeps virtual time from advancing during OS startup.
        tokio::time::pause();
        let request = ModelRequest {
            route: "review".to_string(),
            prompt: "Check this scene.".to_string(),
            rating: Some("general".to_string()),
            context: None,
        };
        let started = tokio::time::Instant::now();
        let review = router.complete_deep(&request);
        tokio::pin!(review);
        let child_started = tokio::task::spawn_blocking(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                if let Ok(text) = std::fs::read_to_string(&pid_path)
                    && let Ok(pid) = text.trim().parse::<u32>()
                {
                    break pid;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "CLI child never wrote its pid file"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let pid = tokio::select! {
            outcome = &mut review => panic!("review completed before child startup: {outcome:?}"),
            result = child_started => result.unwrap(),
        };
        let before_deadline = Duration::from_millis(4999);
        tokio::time::advance(before_deadline).await;
        tokio::select! {
            biased;
            outcome = &mut review => panic!("review completed before the deadline: {outcome:?}"),
            _ = tokio::task::yield_now() => {}
        }
        tokio::time::advance(Duration::from_millis(1)).await;
        let error = tokio::time::timeout(Duration::from_secs(3), review)
            .await
            .expect("timeout must return promptly")
            .expect_err("slow CLI review must time out");
        assert_eq!(
            error
                .downcast_ref::<DeepCheckTimedOut>()
                .map(|err| err.timeout_ms),
            Some(5000),
            "expected DeepCheckTimedOut, got {error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(8));
        tokio::time::resume();

        let mut alive = true;
        for _ in 0..100 {
            let status = std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .expect("run kill -0");
            if !status.success() {
                alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !alive,
            "timed-out CLI child {pid} must be terminated before further checks run"
        );
    }

    #[tokio::test]
    async fn http_router_sends_configured_system_prompt() {
        let (endpoint, captured, server) = spawn_http_capture_server(vec![(
            200,
            serde_json::json!({
                "choices": [{
                    "message": { "content": "ok" },
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        )]);
        let router = ModelRouter::local_only();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "venice"
name = "Venice"
provider = "venice"
endpoint = "{endpoint}"
model = "venice-model"

[[routing]]
route = "draft"
agent = "venice"
purpose = "draft purpose"
system_prompt = "adult-route prompt: keep explicit-rated material on page."
max_tokens = 123
temperature = 0.7
"####
            ),
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let output = router
            .complete(&ModelRequest {
                route: "draft".to_string(),
                prompt: "Draft the scene.".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("http route");

        assert_eq!(output.output, "ok");
        assert_eq!(server.join().expect("server join"), 1);
        let body = captured_json_body(&captured);
        assert_eq!(body["model"], "venice-model");
        assert_eq!(
            body["messages"][0]["content"],
            "adult-route prompt: keep explicit-rated material on page."
        );
        assert_eq!(body["messages"][1]["content"], "Draft the scene.");
        assert!(
            body.get("reasoning_effort").is_none(),
            "unconfigured effort must not send the field: {body}"
        );
    }

    #[tokio::test]
    async fn http_router_sends_route_reasoning_effort_and_extra_body_and_records_effort() {
        let (endpoint, captured, server) = spawn_http_capture_server(vec![
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "draft ok"}, "finish_reason": "stop"}]
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "continued"}, "finish_reason": "stop"}]
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "review ok"}, "finish_reason": "stop"}]
                })
                .to_string(),
            ),
        ]);
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "shared"
name = "Shared HTTP"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "test-model"
reasoning_effort = "high"
extra_body = {{ top_k = 40, provider = {{ route = "flex" }} }}

[[routing]]
route = "draft"
agent = "shared"
max_tokens = 512
temperature = 0.7
reasoning_effort = "low"

[routing.extra_body]
service_tier = "priority"

[[routing]]
route = "review"
agent = "shared"
max_tokens = 256
temperature = 0.2
"####
            ),
        )
        .expect("write config");
        let pool = crate::sqlite::SqlitePool::open(&temp.path().join("usage.db"))
            .await
            .expect("open db");
        let repo = crate::sqlite::Repository::with_model_router(
            pool,
            temp.path().into(),
            ModelRouter::local_only(),
        );
        repo.model_router()
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let draft = repo
            .model_router()
            .complete(&ModelRequest {
                route: "draft".to_string(),
                prompt: "Draft the scene.".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("draft http route");
        let first = captured_json_body(&captured);
        let routes = repo.model_router().list_routes().expect("routes");
        let draft_route = routes
            .iter()
            .find(|route| route.route_name == "draft")
            .expect("draft route");
        assert_eq!(draft_route.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(first["reasoning_effort"], "low");
        assert_eq!(first["top_k"], 40);
        assert_eq!(first["provider"]["route"], "flex");
        assert_eq!(first["service_tier"], "priority");
        assert_eq!(first["model"], "test-model");
        assert_eq!(first["max_tokens"], 512);
        assert_eq!(first["messages"][1]["content"], "Draft the scene.");

        repo.model_router()
            .complete_continuation("draft", None, None, "Draft the scene.", &draft.output)
            .await
            .expect("draft continuation");
        repo.model_router()
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "Review the scene.".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("review http route");

        {
            let bodies = captured.lock().unwrap();
            assert_eq!(bodies.len(), 3);
            let continuation: serde_json::Value =
                serde_json::from_str(&bodies[1]).expect("continuation body");
            assert_eq!(continuation["reasoning_effort"], "low");
            assert_eq!(continuation["service_tier"], "priority");
            let review: serde_json::Value = serde_json::from_str(&bodies[2]).expect("review body");
            assert_eq!(review["reasoning_effort"], "high");
            assert_eq!(review["top_k"], 40);
            assert!(
                review.get("service_tier").is_none(),
                "route-level extra_body must not leak onto other routes: {review}"
            );
        }
        assert_eq!(server.join().expect("server join"), 3);

        let svc = crate::sqlite::SqliteSpindleService::new(repo);
        let report = svc
            .get_model_usage(spindle_core::models::GetModelUsageInput::default())
            .await
            .expect("model usage");
        assert_eq!(report.total_calls, 3);
        let draft_efforts: Vec<_> = report
            .calls
            .iter()
            .filter(|call| call.route == "draft")
            .map(|call| call.reasoning_effort.clone())
            .collect();
        assert_eq!(
            draft_efforts,
            vec![Some("low".to_string()), Some("low".to_string())]
        );
        let review_effort = report
            .calls
            .iter()
            .find(|call| call.route == "review")
            .and_then(|call| call.reasoning_effort.clone());
        assert_eq!(review_effort, Some("high".to_string()));
        let serialized = serde_json::to_string(&report).expect("serialize usage");
        assert!(
            !serialized.contains("service_tier") && !serialized.contains("flex"),
            "extra_body values must not be logged into model_call payloads"
        );
    }

    #[tokio::test]
    async fn explicit_rating_http_request_uses_override_agent_and_prompt() {
        let (endpoint, captured, server) = spawn_http_capture_server(vec![(
            200,
            serde_json::json!({
                "choices": [{
                    "message": { "content": "explicit route ok" },
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        )]);
        let router = ModelRouter::local_only();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "default-draft"
name = "Default Draft"
provider = "openai-compatible"
endpoint = "http://127.0.0.1:9/v1"
model = "default-model"

[[agents]]
id = "venice"
name = "Venice Explicit"
provider = "venice"
endpoint = "{endpoint}"
model = "venice-explicit-model"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "default-draft"
purpose = "default draft prompt"

[[routing]]
route = "draft"
agent = "venice"
rating = "explicit"
purpose = "explicit draft route"
system_prompt = "explicit-route prompt: do not fade out adult-rated material."
"####
            ),
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let output = router
            .complete(&ModelRequest {
                route: "draft".to_string(),
                prompt: "Continue the explicit-rated scene.".to_string(),
                rating: Some("explicit".to_string()),
                context: None,
            })
            .await
            .expect("explicit route");

        assert_eq!(output.output, "explicit route ok");
        assert_eq!(server.join().expect("server join"), 1);
        let body = captured_json_body(&captured);
        assert_eq!(body["model"], "venice-explicit-model");
        let system_prompt = body["messages"][0]["content"]
            .as_str()
            .expect("system prompt");
        assert!(system_prompt.contains("explicit-route prompt"));
        assert!(system_prompt.contains("Explicit-rating drafting directive"));
        assert!(system_prompt.contains("fading to black"));
        assert!(system_prompt.contains("consent"));
    }

    #[tokio::test]
    async fn explicit_rating_continuation_appends_default_drafting_directive() {
        let (endpoint, captured, server) = spawn_http_capture_server(vec![(
            200,
            serde_json::json!({
                "choices": [{
                    "message": { "content": "continued" },
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        )]);
        let router = ModelRouter::local_only();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "venice"
name = "Venice Explicit"
provider = "venice"
endpoint = "{endpoint}"
model = "venice-explicit-model"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "venice"
rating = "explicit"
system_prompt = "configured explicit route prompt."
"####
            ),
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let output = router
            .complete_continuation(
                "draft",
                Some("explicit"),
                None,
                "Original prompt.",
                "Prior output.",
            )
            .await
            .expect("explicit continuation");

        assert_eq!(output.output, "continued");
        assert_eq!(server.join().expect("server join"), 1);
        let body = captured_json_body(&captured);
        let system_prompt = body["messages"][0]["content"]
            .as_str()
            .expect("system prompt");
        assert!(system_prompt.contains("configured explicit route prompt."));
        assert!(system_prompt.contains("Explicit-rating drafting directive"));
        assert_eq!(body["messages"][2]["content"], "Prior output.");
    }

    #[tokio::test]
    async fn configured_embedding_route_uses_model_vectors() {
        let (endpoint, server) = spawn_http_test_server(vec![(
            200,
            serde_json::json!({
                "data": [{
                    "embedding": [3.0, 4.0]
                }]
            })
            .to_string(),
        )]);
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "embed-http"
name = "Embedding HTTP"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "text-embedding-3-small"

[[routing]]
route = "embedding"
agent = "embed-http"
"####
            ),
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let embedding = router
            .embed_text("loyal border regiment")
            .await
            .expect("configured embedding");

        assert_eq!(
            router.embedding_version().expect("embedding version"),
            format!("model-embedding-v1:openai-compatible:{endpoint}:text-embedding-3-small")
        );
        assert_eq!(server.join().expect("server join"), 1);
        assert_eq!(embedding.len(), 2);
        assert!((embedding[0] - 0.6).abs() < 1e-6);
        assert!((embedding[1] - 0.8).abs() < 1e-6);
    }

    #[tokio::test]
    async fn generation_http_embedding_rejects_wrong_dimension() {
        use spindle_core::embeddings::EmbeddingProviderKindV1;
        let (endpoint, server) = spawn_http_test_server(vec![(
            200,
            serde_json::json!({
                "data": [{
                    "embedding": [3.0, 4.0]
                }]
            })
            .to_string(),
        )]);
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "embed-http"
name = "Embedding HTTP"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "text-embedding-3-small"

[[routing]]
route = "embedding"
agent = "embed-http"
"####
            ),
        )
        .expect("write config");
        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");
        let error = router
            .embed_for_generation("loyal border regiment", EmbeddingProviderKindV1::Http, 64)
            .await
            .expect_err("wrong dimension must be rejected");
        assert!(
            format!("{error}").to_lowercase().contains("dimension"),
            "unexpected error: {error}"
        );
        assert_eq!(server.join().expect("server join"), 1);
    }

    #[tokio::test]
    async fn configure_with_health_checks_does_not_require_current_runtime_block_on() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = true
timeout_ms = 25

[[agents]]
id = "external-draft"
name = "External Draft"
provider = "openai-compatible"
endpoint = "http://127.0.0.1:9/v1"
model = "mistral"

[[routing]]
route = "draft"
agent = "external-draft"
"####,
        )
        .expect("write config");

        let configured = router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");
        assert!(configured.health_checks_enabled);

        let agents = router.list_agents().expect("list agents");
        let agent = agents.agents.first().expect("configured agent");
        assert_eq!(agent.status, AgentConfigStatus::Unreachable);
        assert!(agent.health.checked);
        assert!(!agent.health.reachable);
    }

    #[tokio::test]
    async fn health_heartbeat_refreshes_agent_status_between_checks() {
        let _guard = health_env_lock().lock().await;
        let (endpoint, server) = spawn_http_test_server(vec![
            (
                200,
                serde_json::json!({
                    "data": []
                })
                .to_string(),
            ),
            (
                503,
                serde_json::json!({
                    "error": { "message": "down" }
                })
                .to_string(),
            ),
        ]);
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        let disable_path = temp.path().join("spindle-disable.toml");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = true
timeout_ms = 25

[[agents]]
id = "external-draft"
name = "External Draft"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "mistral"

[[routing]]
route = "draft"
agent = "external-draft"
"####
            ),
        )
        .expect("write config");
        std::fs::write(
            &disable_path,
            r####"
[health_check]
enabled = false
"####,
        )
        .expect("write disable config");

        unsafe {
            std::env::set_var("SPINDLE_HEALTH_CHECK_INTERVAL_MS", "25");
        }

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let initial_agents = router.list_agents().expect("list agents");
        let initial_agent = initial_agents.agents.first().expect("configured agent");
        assert_eq!(initial_agent.status, AgentConfigStatus::Active);
        assert!(initial_agent.health.checked);
        assert!(initial_agent.health.reachable);

        tokio::time::sleep(Duration::from_millis(100)).await;

        let refreshed_agents = router.list_agents().expect("list agents");
        let refreshed_agent = refreshed_agents.agents.first().expect("configured agent");
        assert_eq!(refreshed_agent.status, AgentConfigStatus::Unreachable);
        assert!(refreshed_agent.health.checked);
        assert!(!refreshed_agent.health.reachable);
        assert!(
            refreshed_agent.health.status_code == Some(503)
                || refreshed_agent.health.message.is_some()
        );

        router
            .configure(Some(&disable_path.display().to_string()))
            .expect("disable heartbeat");
        unsafe {
            std::env::remove_var("SPINDLE_HEALTH_CHECK_INTERVAL_MS");
        }

        assert_eq!(server.join().expect("server join"), 2);
    }

    #[tokio::test]
    async fn http_router_retries_after_rate_limit() {
        let (endpoint, server) = spawn_http_test_server(vec![
            (
                429,
                serde_json::json!({
                    "error": { "message": "rate limit" }
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{
                        "message": { "content": "retried successfully" },
                        "finish_reason": "stop"
                    }]
                })
                .to_string(),
            ),
        ]);
        let router = http_test_router(&endpoint);

        let output = router
            .complete(&ModelRequest {
                route: "review".to_string(),
                prompt: "Check this scene".to_string(),
                rating: None,
                context: None,
            })
            .await
            .expect("http route retries");

        assert_eq!(output.adapter_kind, "http");
        assert_eq!(output.output, "retried successfully");
        assert_eq!(server.join().expect("server join"), 2);
    }

    #[tokio::test]
    async fn model_usage_records_provider_tokens_unknowns_and_continuations_without_prose() {
        let (endpoint, server) = spawn_http_test_server(vec![
            (200, serde_json::json!({"choices": [{"message": {"content": "PRIVATE PROSE"}, "finish_reason": "length"}],
                "usage": {"prompt_tokens": 120, "completion_tokens": 30, "prompt_tokens_details": {"cached_tokens": 80}}}).to_string()),
            (200, serde_json::json!({"choices": [{"message": {"content": "continuation"}, "finish_reason": "stop"}]}).to_string()),
        ]);
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("usage.db"))
            .await
            .unwrap();
        let repo = crate::sqlite::Repository::with_model_router(
            pool,
            tmp.path().into(),
            http_test_router(&endpoint),
        );
        let request = ModelRequest {
            route: "review".into(),
            prompt: "PRIVATE PROMPT".into(),
            ..Default::default()
        };
        let response = repo.model_router().complete(&request).await.unwrap();
        assert!(response.elapsed_ms.is_some() && response.call_id.is_some());
        assert_eq!(response.usage.unwrap().cached_input_tokens, Some(80));
        repo.model_router()
            .complete_continuation("review", None, None, &request.prompt, &response.output)
            .await
            .unwrap();
        assert_eq!(server.join().unwrap(), 2);
        let reopened = crate::sqlite::SqlitePool::open(&tmp.path().join("usage.db"))
            .await
            .unwrap();
        let svc =
            crate::sqlite::SqliteSpindleService::new(crate::sqlite::Repository::with_model_router(
                reopened,
                tmp.path().into(),
                ModelRouter::local_only(),
            ));
        let report = svc.get_model_usage(Default::default()).await.unwrap();
        assert_eq!(
            (report.total_calls, report.calls_with_unknown_tokens),
            (2, 1)
        );
        assert_eq!(
            (report.known_input_tokens, report.known_output_tokens),
            (120, 30)
        );
        assert_eq!(report.unattributed_calls, 2);
        assert!(!serde_json::to_string(&report).unwrap().contains("PRIVATE"));
    }

    #[tokio::test]
    async fn model_usage_records_attribution_sampling_and_filters_without_prose() {
        use spindle_core::models::GetModelUsageInput;

        let (endpoint, server) = spawn_http_test_server(vec![
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "CONFIDENTIAL DRAFT PROSE"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 210, "completion_tokens": 55}
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "{\"findings\":[]}"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 90, "completion_tokens": 12}
                })
                .to_string(),
            ),
        ]);
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("usage_attr.db"))
            .await
            .unwrap();
        let repo = crate::sqlite::Repository::with_model_router(
            pool.clone(),
            tmp.path().into(),
            http_test_router(&endpoint),
        );
        let svc = crate::sqlite::SqliteSpindleService::new(repo);
        let project =
            serde_json::from_value::<spindle_core::models::CreateProjectInput>(serde_json::json!({
                "name": "Telemetry Project",
                "genre": "fantasy",
                "project_type": "novel",
                "reader_contract": {
                    "promise": "grim intrigue",
                    "tone": "taut",
                    "content_boundaries": ["safe"],
                    "tropes": [],
                    "anti_tropes": [],
                    "emotional_payoffs": ["catharsis"]
                }
            }))
            .unwrap();
        let project = svc.create_project(project).await.unwrap();

        // Seed an active authoring_run row to verify automatic run_id attribution
        // when RequestContext omits run_id.
        let project_id_for_run = project.project_id.clone();
        pool.write(move |conn| {
            conn.execute(
                "INSERT INTO authoring_run (
                    id, project_id, active_branch_id, book_number,
                    start_chapter, end_chapter, checkpoint_interval,
                    last_checkpoint_end_chapter, artifacts_dir, editorial_directives,
                    status, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, 1, 1, 5, 2, 0, 'artifacts', '[]', 'active', 1000, 2000)",
                rusqlite::params![
                    "authoring_run:test-run-01",
                    project_id_for_run,
                    project.branch_id
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();

        let draft_prompt =
            "Write exactly one scene for Spindle and return JSON only.\nCONFIDENTIAL CONTEXT";
        let expected_hash = compute_context_packet_hash(draft_prompt);
        svc.repository()
            .model_router()
            .complete(&ModelRequest {
                route: "review".into(),
                prompt: draft_prompt.into(),
                rating: None,
                context: Some(RequestContext {
                    project_id: Some(project.project_id.clone()),
                    scene_id: Some("scene:sc-01".into()),
                    prompt_template_id: Some(
                        HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID.to_string(),
                    ),
                    prompt_version: Some(HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION.to_string()),
                    ..Default::default()
                }),
            })
            .await
            .unwrap();

        let world_rule_prompt =
            "Evaluate whether the scene prose semantically violates any of the world rules.";
        svc.repository()
            .model_router()
            .complete(&ModelRequest {
                route: "review".into(),
                prompt: world_rule_prompt.into(),
                rating: None,
                context: Some(RequestContext {
                    project_id: Some(project.project_id.clone()),
                    scene_id: Some("scene:sc-02".into()),
                    run_id: Some("authoring_run:explicit-run-02".into()),
                    ..Default::default()
                }),
            })
            .await
            .unwrap();

        assert_eq!(server.join().unwrap(), 2);

        let all_calls = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(all_calls.total_calls, 2);
        assert_eq!(all_calls.calls.len(), 2);
        let serialized = serde_json::to_string(&all_calls).unwrap();
        assert!(!serialized.contains("CONFIDENTIAL"));

        let first_call = all_calls
            .calls
            .iter()
            .find(|c| c.scene_id.as_deref() == Some("scene:sc-01"))
            .expect("sc-01 call recorded");
        assert_eq!(
            first_call.run_id.as_deref(),
            Some("authoring_run:test-run-01"),
            "active authoring_run should be attributed when context.run_id is omitted"
        );
        assert_eq!(
            first_call.prompt_template_id.as_deref(),
            Some(HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID)
        );
        assert_eq!(
            first_call.prompt_version.as_deref(),
            Some(HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION)
        );
        assert_eq!(
            first_call.context_packet_hash.as_deref(),
            Some(expected_hash.as_str())
        );
        assert_eq!(first_call.temperature, Some(0.2));
        assert_eq!(first_call.top_p, Some(0.95));
        assert_eq!(first_call.max_tokens, Some(256));

        let second_call = all_calls
            .calls
            .iter()
            .find(|c| c.scene_id.as_deref() == Some("scene:sc-02"))
            .expect("sc-02 call recorded");
        assert_eq!(
            second_call.run_id.as_deref(),
            Some("authoring_run:explicit-run-02")
        );
        assert_eq!(
            second_call.prompt_template_id.as_deref(),
            Some(WORLD_RULE_DEEP_CHECK_PROMPT_TEMPLATE_ID)
        );
        assert_eq!(
            second_call.prompt_version.as_deref(),
            Some(WORLD_RULE_DEEP_CHECK_PROMPT_VERSION)
        );

        let filtered_by_scene = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                scene_id: Some("scene:sc-01".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(filtered_by_scene.total_calls, 1);
        assert_eq!(
            filtered_by_scene.calls[0].scene_id.as_deref(),
            Some("scene:sc-01")
        );

        let filtered_by_run = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:explicit-run-02".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(filtered_by_run.total_calls, 1);
        assert_eq!(
            filtered_by_run.calls[0].scene_id.as_deref(),
            Some("scene:sc-02")
        );

        let filtered_by_template = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                prompt_template_id: Some(WORLD_RULE_DEEP_CHECK_PROMPT_TEMPLATE_ID.into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(filtered_by_template.total_calls, 1);
        assert_eq!(
            filtered_by_template.calls[0].prompt_template_id.as_deref(),
            Some(WORLD_RULE_DEEP_CHECK_PROMPT_TEMPLATE_ID)
        );
    }

    #[tokio::test]
    async fn save_scene_draft_backfills_scene_id_only_for_originating_generation() {
        use spindle_core::models::{
            ContentRating, ContinueGenerationInput, GetModelUsageInput, ReviseGenerationInput,
            SaveSceneDraftInput,
        };

        let (endpoint, server) = spawn_http_test_server(vec![
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "Scene 1 initial draft prose."}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 100, "completion_tokens": 30}
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "Scene 1 revised draft prose."}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 110, "completion_tokens": 35}
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "Scene 2 draft prose."}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 120, "completion_tokens": 40}
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "Abandoned draft prose."}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 90, "completion_tokens": 25}
                })
                .to_string(),
            ),
        ]);
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("scoped_backfill.db");
        let pool = crate::sqlite::SqlitePool::open(&db_path).await.unwrap();
        let repo = crate::sqlite::Repository::with_model_router(
            pool.clone(),
            tmp.path().into(),
            http_test_router(&endpoint),
        );
        let svc = crate::sqlite::SqliteSpindleService::new(repo);
        let project =
            serde_json::from_value::<spindle_core::models::CreateProjectInput>(serde_json::json!({
                "name": "Scoped Backfill Project",
                "genre": "fantasy",
                "project_type": "novel",
                "reader_contract": {
                    "promise": "tight continuity",
                    "tone": "taut",
                    "content_boundaries": ["safe"],
                    "tropes": [],
                    "anti_tropes": [],
                    "emotional_payoffs": ["catharsis"]
                }
            }))
            .unwrap();
        let project = svc.create_project(project).await.unwrap();

        // Pending generation 1 (initial draft + revision) for scene 1.
        let gen_1_initial = svc
            .continue_generation(ContinueGenerationInput {
                route: "draft".into(),
                original_prompt: "Draft scene 1 opening.".into(),
                prior_output: String::new(),
                rating: Some("general".into()),
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:run-scene-1".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let gen_1_revised = svc
            .revise_generation(ReviseGenerationInput {
                generation_id: gen_1_initial.generation_id.clone().expect("gen_1 id"),
                edit_instructions: "Sharpen the sensory detail.".into(),
                context: None,
            })
            .await
            .unwrap();

        // Pending generation 2 for scene 2 (created while generation 1 is still unsaved).
        let gen_2 = svc
            .continue_generation(ContinueGenerationInput {
                route: "draft".into(),
                original_prompt: "Draft scene 2 harbour confrontation.".into(),
                prior_output: String::new(),
                rating: Some("general".into()),
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:run-scene-2".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        // Abandoned generation from another run (never saved to any scene).
        let _gen_abandoned = svc
            .continue_generation(ContinueGenerationInput {
                route: "draft".into(),
                original_prompt: "Abandoned draft from another run.".into(),
                prior_output: String::new(),
                rating: Some("general".into()),
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:run-abandoned".into()),
                ..Default::default()
            })
            .await
            .unwrap();

        assert_eq!(server.join().unwrap(), 4);

        // Save scene 1 with generation 1's revised receipt.
        let scene_1 = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: "Scene 1 final text with sharpened sensory detail.".into(),
                summary: "Scene 1".into(),
                content_rating: ContentRating::General,
                generation_id: gen_1_revised.generation_id.clone(),
                ..Default::default()
            })
            .await
            .unwrap();

        // Only generation 1's two originating calls (initial + revision) get scene_1.scene_id.
        let scene_1_usage = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                scene_id: Some(scene_1.scene_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            scene_1_usage.total_calls, 2,
            "scene 1 save must backfill only generation 1's initial and revision calls"
        );
        assert!(
            scene_1_usage
                .calls
                .iter()
                .all(|c| c.run_id.as_deref() == Some("authoring_run:run-scene-1")),
            "scene 1 calls must all belong to run-scene-1"
        );

        // Generation 2's call is still pending (scene_id == None).
        let run_2_before = svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:run-scene-2".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(run_2_before.total_calls, 1);
        assert_eq!(
            run_2_before.calls[0].scene_id, None,
            "pending generation 2 must not be claimed by scene 1's save"
        );

        // Reopen a fresh service instance to verify SQLite-persisted receipt->call linkage.
        let reopened_pool = crate::sqlite::SqlitePool::open(&db_path).await.unwrap();
        let reopened_svc =
            crate::sqlite::SqliteSpindleService::new(crate::sqlite::Repository::with_model_router(
                reopened_pool,
                tmp.path().into(),
                ModelRouter::local_only(),
            ));

        // Save scene 2 with generation 2's receipt.
        let scene_2 = reopened_svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 2,
                full_text: "Scene 2 harbour confrontation text.".into(),
                summary: "Scene 2".into(),
                content_rating: ContentRating::General,
                generation_id: gen_2.generation_id.clone(),
                ..Default::default()
            })
            .await
            .unwrap();

        let scene_2_usage = reopened_svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                scene_id: Some(scene_2.scene_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            scene_2_usage.total_calls, 1,
            "scene 2 save must backfill only generation 2's call"
        );
        assert_eq!(
            scene_2_usage.calls[0].run_id.as_deref(),
            Some("authoring_run:run-scene-2")
        );

        // Abandoned generation still has scene_id == None.
        let abandoned_usage = reopened_svc
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id.clone()),
                run_id: Some("authoring_run:run-abandoned".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(abandoned_usage.total_calls, 1);
        assert_eq!(
            abandoned_usage.calls[0].scene_id, None,
            "abandoned generation must remain unattributed to any scene"
        );
    }

    #[tokio::test]
    async fn http_partial_non_prose_finishes_do_not_count_as_completed_drafts() {
        let filtered = serde_json::json!({"choices":[{"message":{"role":"assistant","content":"Only the first line."},"finish_reason":"content_filter"}]});
        let requested = serde_json::json!({"choices":[{"message":{"role":"assistant","content":"Only the first line.","tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"get_chapter_briefing","arguments":"{}"}}]},"finish_reason":"tool_calls"}]});
        let (endpoint, server) = spawn_http_test_server(vec![
            (200, filtered.to_string()),
            (200, requested.to_string()),
        ]);
        let router = http_test_router(&endpoint);
        let request = ModelRequest {
            route: "draft".into(),
            prompt: "Write a story.".into(),
            ..Default::default()
        };
        let first = router.complete(&request).await;
        let second = router
            .complete_continuation("draft", None, None, &request.prompt, "It was dusk.")
            .await;
        assert_eq!(server.join().unwrap(), 2);
        assert_eq!(
            (first.is_err(), second.is_err()),
            (true, true),
            "A stopped partial or tool request cannot be accepted as finished prose"
        );
    }

    #[tokio::test]
    async fn http_prose_finish_contract_matches_on_initial_and_continuation() {
        use serde_json::json;

        let cases = [
            (
                "stop",
                json!({"choices":[{"message":{"content":"A final line."},"finish_reason":"stop"}]}),
                Some(("A final line.", false)),
            ),
            (
                "length",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":"length"}]}),
                Some(("A first line.", true)),
            ),
            (
                "reasoning exhausted output budget",
                json!({"choices":[{"message":{"content":""},"finish_reason":"length"}]}),
                Some(("", true)),
            ),
            (
                "omitted reason",
                json!({"choices":[{"message":{"content":"Legacy line."}}]}),
                Some(("Legacy line.", false)),
            ),
            (
                "null reason",
                json!({"choices":[{"message":{"content":"Legacy line."},"finish_reason":null}]}),
                Some(("Legacy line.", false)),
            ),
            (
                "legacy top-level output",
                json!({"output":"Legacy line."}),
                Some(("Legacy line.", false)),
            ),
            (
                "legacy top-level filtered output",
                json!({"output":"A first line.","finish_reason":"content_filter"}),
                None,
            ),
            (
                "legacy top-level truncated output",
                json!({"output":"A first line.","finish_reason":"length"}),
                Some(("A first line.", true)),
            ),
            (
                "empty tool placeholders",
                json!({"choices":[{"message":{"content":"A final line.","tool_calls":[],"function_call":null},"finish_reason":"stop"}]}),
                Some(("A final line.", false)),
            ),
            (
                "filtered",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":"content_filter"}]}),
                None,
            ),
            (
                "tool finish",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":"tool_calls"}]}),
                None,
            ),
            (
                "legacy function finish",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":"function_call"}]}),
                None,
            ),
            (
                "tool payload with omitted reason",
                json!({"choices":[{"message":{"content":"A first line.","tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"lookup","arguments":"{}"}}]}}]}),
                None,
            ),
            (
                "function payload with stop",
                json!({"choices":[{"message":{"content":"A first line.","function_call":{"name":"lookup","arguments":"{}"}},"finish_reason":"stop"}]}),
                None,
            ),
            (
                "unknown reason",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":"quota_exceeded"}]}),
                None,
            ),
            (
                "malformed reason",
                json!({"choices":[{"message":{"content":"A first line."},"finish_reason":42}]}),
                None,
            ),
            (
                "empty stop",
                json!({"choices":[{"message":{"content":" \n"},"finish_reason":"stop"}]}),
                None,
            ),
            (
                "no text or reason",
                json!({"choices":[{"message":{"content":null}}]}),
                None,
            ),
        ];
        let responses = cases
            .iter()
            .flat_map(|(_, body, _)| [(200, body.to_string()), (200, body.to_string())])
            .collect();
        let (endpoint, captured, server) = spawn_http_capture_server(responses);
        let router = http_test_router(&endpoint);
        let request = ModelRequest {
            route: "draft".into(),
            prompt: "Write a story.".into(),
            ..Default::default()
        };
        let mut unexpected = Vec::new();
        for (name, _, expected) in &cases {
            let initial = router.complete(&request).await;
            let continuation = router
                .complete_continuation("draft", None, None, &request.prompt, "Prior text.")
                .await;
            for (path, result) in [("initial", initial), ("continuation", continuation)] {
                let actual = result
                    .as_ref()
                    .ok()
                    .map(|response| (response.output.as_str(), response.truncated));
                if actual != *expected {
                    unexpected.push(format!("{path} {name}: {actual:?}, expected {expected:?}"));
                } else if let Err(error) = result
                    && error.downcast_ref::<RejectedHttpCompletion>().is_none()
                {
                    unexpected.push(format!("{path} {name}: unexpected error {error:#}"));
                }
            }
        }
        assert_eq!(server.join().unwrap(), 2 * cases.len());
        let requests = captured.lock().unwrap();
        let (pairs, remainder) = requests.as_chunks::<2>();
        assert!(remainder.is_empty());
        assert_eq!(pairs.len(), cases.len());
        for [initial, continuation] in pairs {
            let initial: serde_json::Value = serde_json::from_str(initial).unwrap();
            let continuation: serde_json::Value = serde_json::from_str(continuation).unwrap();
            assert_eq!(initial["messages"].as_array().unwrap().len(), 2);
            assert_eq!(continuation["messages"][2]["role"], "assistant");
            assert_eq!(continuation["messages"][2]["content"], "Prior text.");
        }
        assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
    }

    #[tokio::test]
    async fn http_rejected_draft_replies_record_usage_without_receipts() {
        use spindle_core::models::{ContinueGenerationInput, GetModelUsageInput, TestAgentInput};

        let responses = [
            ("Filtered line.", "content_filter", 5, 2),
            ("A first line.", "length", 11, 4),
            ("Tool preamble.", "tool_calls", 13, 6),
            (" A final line.", "stop", 17, 8),
        ];
        let (endpoint, server) = spawn_http_test_server(
            responses
                .into_iter()
                .map(|(text, reason, input, output)| {
                    (
                        200,
                        serde_json::json!({
                            "choices":[{"message":{"content":text},"finish_reason":reason}],
                            "usage":{"prompt_tokens":input,"completion_tokens":output}
                        })
                        .to_string(),
                    )
                })
                .collect(),
        );
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("finishes.db");
        let pool = crate::sqlite::SqlitePool::open(&db).await.unwrap();
        let service =
            crate::sqlite::SqliteSpindleService::new(crate::sqlite::Repository::with_model_router(
                pool,
                temp.path().into(),
                http_test_router(&endpoint),
            ));
        let run_id = "authoring_run:http-finish-control";
        let prompt = "Write a story.";
        let initial = TestAgentInput {
            agent_id: "test-agent".into(),
            route: Some("draft".into()),
            test_prompt: Some(prompt.into()),
            run_id: Some(run_id.into()),
            ..Default::default()
        };
        let filtered = service.test_agent(initial.clone()).await;
        let partial = service.test_agent(initial).await.expect("resumable draft");
        assert!(partial.truncated);
        assert_eq!(partial.output, "A first line.");
        let partial_id = partial.generation_id.expect("resumable draft receipt");
        let continuation = ContinueGenerationInput {
            route: "draft".into(),
            original_prompt: prompt.into(),
            prior_output: partial.output,
            run_id: Some(run_id.into()),
            ..Default::default()
        };
        let tool = service.continue_generation(continuation.clone()).await;
        let finished = service
            .continue_generation(continuation)
            .await
            .expect("successful continuation");
        assert!(!finished.truncated);
        assert_eq!(finished.output, " A final line.");
        let finished_id = finished.generation_id.expect("complete draft receipt");
        assert_eq!(server.join().unwrap(), 4);
        drop(service);

        let pool = crate::sqlite::SqlitePool::open(&db).await.unwrap();
        let receipts: Vec<(String, String)> = pool
            .read(|conn| {
                let mut stmt =
                    conn.prepare("SELECT id, output_text FROM generation_receipt ORDER BY id")?;
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .await
            .unwrap();
        let mut expected_receipts = vec![
            (partial_id, "A first line.".into()),
            (finished_id, "A first line. A final line.".into()),
        ];
        expected_receipts.sort();
        let reopened =
            crate::sqlite::SqliteSpindleService::new(crate::sqlite::Repository::with_model_router(
                pool,
                temp.path().into(),
                ModelRouter::local_only(),
            ));
        let usage = reopened
            .get_model_usage(GetModelUsageInput {
                run_id: Some(run_id.into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut attempts: Vec<_> = usage
            .calls
            .iter()
            .map(|call| {
                let input = call.usage.as_ref().and_then(|tokens| tokens.input_tokens);
                let output = call.usage.as_ref().and_then(|tokens| tokens.output_tokens);
                (input, output, call.outcome.as_str())
            })
            .collect();
        attempts.sort_unstable();
        assert_eq!(usage.total_calls, 4);
        assert_eq!(usage.calls_with_unknown_tokens, 0);
        assert_eq!(
            (usage.known_input_tokens, usage.known_output_tokens),
            (46, 20)
        );
        assert_eq!(
            (filtered.is_err(), tool.is_err(), receipts, attempts),
            (
                true,
                true,
                expected_receipts,
                vec![
                    (Some(5), Some(2), "failed"),
                    (Some(11), Some(4), "truncated"),
                    (Some(13), Some(6), "failed"),
                    (Some(17), Some(8), "succeeded"),
                ],
            ),
            "rejected replies must count as paid calls without creating draft receipts"
        );
    }

    #[tokio::test]
    async fn configured_http_continuation_rejects_tool_requests_without_receipts() {
        use spindle_core::models::ContinueGenerationInput;
        let tool_response = serde_json::json!({
            "choices": [{
                "message": {"content": "A partial fragment."},
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 5, "completion_tokens": 3}
        });
        let (endpoint, server) = spawn_http_test_server(vec![(200, tool_response.to_string())]);
        let router = http_test_router(&endpoint);
        {
            let mut runtime = router.runtime.write().unwrap();
            let mut custom_route = runtime.routes.get("draft").unwrap().clone();
            custom_route.route_name = "backup_draft".into();
            custom_route.model_name = "test-agent".into();
            runtime
                .routes
                .insert(custom_route.route_name.clone(), custom_route);
        }
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("continuation.db");
        let pool = crate::sqlite::SqlitePool::open(&db).await.unwrap();
        let service = crate::sqlite::SqliteSpindleService::new(
            crate::sqlite::Repository::with_model_router(pool, temp.path().into(), router),
        );
        let result = service
            .continue_generation(ContinueGenerationInput {
                route: "backup_draft".into(),
                original_prompt: "Write a story.".into(),
                prior_output: "The opening.".into(),
                ..Default::default()
            })
            .await;
        assert_eq!(server.join().unwrap(), 1);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let receipts: usize = conn
            .query_row("SELECT COUNT(*) FROM generation_receipt", [], |row| {
                row.get(0)
            })
            .unwrap();
        let usage = service.get_model_usage(Default::default()).await.unwrap();
        assert_eq!(
            (result.is_err(), receipts, usage.total_calls),
            (true, 0, 1),
            "{result:?}"
        );
        assert_eq!(
            (usage.known_input_tokens, usage.known_output_tokens),
            (5, 3)
        );
        assert_eq!(usage.calls[0].outcome, "failed");
    }

    #[tokio::test]
    async fn style_revision_only_offers_a_patch_for_complete_prose() {
        use serde_json::json;
        use spindle_core::models::{
            ContentRating, CreateProjectInput, ReaderContract, SaveSceneDraftInput,
        };
        use spindle_core::style::{
            CreateStyleProfileFromMarkdownInput, CreateStyleRevisionPatchInput,
        };

        let cases = [
            ("stop", json!("Revised opening."), Some("Revised opening.")),
            ("tool_calls", json!("Only a preamble."), None),
            ("length", json!("An unfinished line."), None),
            ("stop", serde_json::Value::Null, None),
            ("content_filter", json!("A filtered line."), None),
        ];
        let mut responses: Vec<_> = cases.iter().map(|(reason, content, _)| {
            (200, json!({
                "choices": [{"message": {"role": "assistant", "content": content}, "finish_reason": reason}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3}
            }).to_string())
        }).collect();
        responses.push((
            200,
            json!({
                "output": "Legacy revised opening.",
                "usage": {"prompt_tokens": 5, "completion_tokens": 3}
            })
            .to_string(),
        ));
        let (endpoint, server) = spawn_http_test_server(responses);
        let router = http_test_router(&endpoint);
        {
            let mut runtime = router.runtime.write().unwrap();
            let mut style = runtime.routes.get("draft").unwrap().clone();
            style.route_name = "style_revise".into();
            style.model_name = "test-agent".into();
            runtime.routes.insert(style.route_name.clone(), style);
        }
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("style.db");
        let pool = crate::sqlite::SqlitePool::open(&db).await.unwrap();
        let service = crate::sqlite::SqliteSpindleService::new(
            crate::sqlite::Repository::with_model_router(pool, temp.path().into(), router),
        );
        let project = service
            .create_project(CreateProjectInput {
                name: "Style completion fixture".into(),
                genre: "fantasy".into(),
                project_type: "novel".into(),
                reader_contract: ReaderContract {
                    promise: "A clear story".into(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap();
        let corpus = temp.path().join("style.md");
        std::fs::write(&corpus, "The wind moved across the plain. She watched it without speaking. The clouds parted and morning arrived.").unwrap();
        let profile = service
            .create_style_profile_from_markdown(CreateStyleProfileFromMarkdownInput {
                project_id: project.project_id.clone(),
                profile_name: "House style".into(),
                source_paths: vec![corpus.as_os_str().to_str().unwrap().into()],
                recursive: None,
                include_globs: None,
                exclude_globs: None,
                max_files: None,
                max_bytes_per_file: None,
                max_total_words: None,
                apply: None,
                application_mode: None,
                source_sample_word_budget: None,
                metrics_only: Some(true),
                force_apply: None,
            })
            .await
            .unwrap();
        let scene = service
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: "Original opening.".into(),
                summary: "The opening".into(),
                content_rating: ContentRating::General,
                ..Default::default()
            })
            .await
            .unwrap();
        let input = CreateStyleRevisionPatchInput {
            project_id: project.project_id,
            scene_id: Some(scene.scene_id.clone()),
            chapter_id: None,
            profile_id: Some(profile.profile.profile_id),
            max_suggestions: None,
            instructions: None,
            run_evaluation: None,
            run_validator_preflight: None,
            minimum_improvement_score: None,
        };
        let mut outputs = Vec::new();
        for _ in 0..=cases.len() {
            outputs.push(service.create_style_revision_patch(input.clone()).await);
        }
        assert_eq!(server.join().unwrap(), cases.len() + 1);
        let saved = service
            .repository()
            .get_scene(&scene.scene_id)
            .await
            .unwrap();
        assert_eq!(saved.full_text, "Original opening.");
        let usage = service
            .get_model_usage(spindle_core::models::GetModelUsageInput {
                scene_id: Some(scene.scene_id),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            (
                usage.total_calls,
                usage.known_input_tokens,
                usage.known_output_tokens
            ),
            (6, 30, 18)
        );
        let mut outcomes: Vec<_> = usage
            .calls
            .iter()
            .map(|call| call.outcome.as_str())
            .collect();
        outcomes.sort_unstable();
        assert_eq!(
            outcomes,
            [
                "failed",
                "failed",
                "failed",
                "succeeded",
                "succeeded",
                "truncated"
            ]
        );
        let actual: Vec<_> = outputs
            .iter()
            .map(|output| {
                output
                    .as_ref()
                    .ok()
                    .map(|patch| patch.scenes[0].revised_text.as_str())
            })
            .collect();
        let expected: Vec<_> = cases
            .iter()
            .map(|(_, _, text)| *text)
            .chain([Some("Legacy revised opening.")])
            .collect();
        assert_eq!(actual, expected);
        assert!(
            outputs[4]
                .as_ref()
                .unwrap_err()
                .downcast_ref::<ContentPolicyRefusal>()
                .is_some()
        );
    }

    fn http_test_router(endpoint: &str) -> ModelRouter {
        let review_route = ModelRoute {
            route_name: "review".to_string(),
            adapter_kind: "http".to_string(),
            model_name: "test-model".to_string(),
            purpose: "revision review".to_string(),
            system_prompt: "revision review".to_string(),
            max_tokens: Some(256),
            temperature: Some(0.2),
            top_p: Some(0.95),
            seed: None,
            stop: Vec::new(),
            builtin_default: false,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        };
        let draft_route = ModelRoute {
            route_name: "draft".to_string(),
            adapter_kind: "http".to_string(),
            model_name: "test-model".to_string(),
            purpose: "scene drafting".to_string(),
            system_prompt: "scene drafting".to_string(),
            max_tokens: Some(512),
            temperature: Some(0.7),
            top_p: Some(0.9),
            seed: None,
            stop: Vec::new(),
            builtin_default: false,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        };
        let review_rule = RoutingRule {
            route: "review".to_string(),
            agent: "test-agent".to_string(),
            fallback: None,
            purpose: Some("revision review".to_string()),
            system_prompt: None,
            max_tokens: Some(256),
            temperature: Some(0.2),
            top_p: Some(0.95),
            seed: None,
            stop: Vec::new(),
            rating: None,
            reasoning_effort: None,
            extra_body: None,
        };
        let draft_rule = RoutingRule {
            route: "draft".to_string(),
            agent: "test-agent".to_string(),
            fallback: None,
            purpose: Some("scene drafting".to_string()),
            system_prompt: None,
            max_tokens: Some(512),
            temperature: Some(0.7),
            top_p: Some(0.9),
            seed: None,
            stop: Vec::new(),
            rating: None,
            reasoning_effort: None,
            extra_body: None,
        };
        let agent = ConfiguredAgent {
            tokenizer: None,
            id: "test-agent".to_string(),
            name: "Test Agent".to_string(),
            provider: "openai-compatible".to_string(),
            endpoint: endpoint.to_string(),
            model: "test-model".to_string(),
            api_key_env: None,
            max_context: None,
            ratings: vec![
                "general".to_string(),
                "teen".to_string(),
                "mature".to_string(),
            ],
            quality_tier: None,
            capabilities: Vec::new(),
            notes: None,
            effort: None,
            max_turns: None,
            agent_profile: None,
            working_directory: None,
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
            extra_args: Vec::new(),
            reasoning_effort: None,
            extra_body: None,
        };
        let runtime = RuntimeConfig {
            draft_dispatch_revision: ulid::Ulid::new().to_string(),
            source_path: None,
            config_error: None,
            routes: BTreeMap::from([
                (review_route.route_name.clone(), review_route),
                (draft_route.route_name.clone(), draft_route),
            ]),
            rating_routes: BTreeMap::new(),
            routing_rules: vec![review_rule, draft_rule],
            agents: BTreeMap::from([(
                agent.id.clone(),
                AgentRuntime {
                    config: agent,
                    resolved_api_key: None,
                    health: AgentHealthStatus {
                        checked: false,
                        reachable: true,
                        status_code: None,
                        message: None,
                    },
                },
            )]),
            health_checks_enabled: false,
            health_check_timeout: Duration::from_millis(1500),
            deep_check_timeout: Duration::from_millis(
                crate::agent_config::DEFAULT_DEEP_CHECK_TIMEOUT_MS,
            ),
            route_import_to_explicit: false,
        };

        ModelRouter {
            runtime: Arc::new(RwLock::new(runtime)),
            http_client: reqwest::Client::new(),
            health_generation: Arc::new(AtomicU64::new(0)),
            usage_pool: None,
            token_count_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            tokenizer_cache: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            dispatch_log: Arc::new(RwLock::new(None)),
        }
    }

    fn spawn_http_test_server(
        responses: Vec<(u16, String)>,
    ) -> (String, thread::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let address = listener.local_addr().expect("listener address");
        let handle = thread::spawn(move || {
            let mut handled = 0usize;
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept request");
                let mut buffer = [0_u8; 8192];
                let _ = stream.read(&mut buffer);
                let status_text = match status {
                    200 => "OK",
                    429 => "Too Many Requests",
                    503 => "Service Unavailable",
                    _ => "Test Response",
                };
                let response = format!(
                    "HTTP/1.1 {status} {status_text}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write response");
                stream.flush().expect("flush response");
                handled += 1;
            }
            handled
        });

        (format!("http://{address}/v1"), handle)
    }

    pub(super) fn spawn_http_capture_server(
        responses: Vec<(u16, String)>,
    ) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let address = listener.local_addr().expect("listener address");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_for_thread = Arc::clone(&captured);
        let handle = thread::spawn(move || {
            let mut handled = 0usize;
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept request");
                let mut raw = Vec::new();
                let mut chunk = [0_u8; 65536];
                loop {
                    let count = stream.read(&mut chunk).expect("read request");
                    if count == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..count]);
                    let current = String::from_utf8_lossy(&raw);
                    if let Some((headers, body_part)) = current.split_once("\r\n\r\n") {
                        let expected_len = headers
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if body_part.len() >= expected_len {
                            break;
                        }
                    }
                }
                let request = String::from_utf8_lossy(&raw).to_string();
                let request_body = request
                    .split_once("\r\n\r\n")
                    .map(|(_, body)| body.to_string())
                    .unwrap_or_default();
                captured_for_thread.lock().unwrap().push(request_body);

                let status_text = match status {
                    200 => "OK",
                    429 => "Too Many Requests",
                    503 => "Service Unavailable",
                    _ => "Test Response",
                };
                let response = format!(
                    "HTTP/1.1 {status} {status_text}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write response");
                stream.flush().expect("flush response");
                handled += 1;
            }
            handled
        });

        (format!("http://{address}/v1"), captured, handle)
    }

    pub(super) fn captured_json_body(captured: &Arc<Mutex<Vec<String>>>) -> serde_json::Value {
        let requests = captured.lock().unwrap();
        let body = requests.first().expect("captured request body");
        serde_json::from_str(body).expect("request body json")
    }

    fn grok_draft_route() -> ModelRoute {
        ModelRoute {
            route_name: "draft".to_string(),
            adapter_kind: "grok".to_string(),
            model_name: "grok-agent".to_string(),
            purpose: "scene drafting".to_string(),
            system_prompt: "You are the drafting model.".to_string(),
            max_tokens: None,
            temperature: None,
            top_p: None,
            seed: None,
            stop: Vec::new(),
            builtin_default: false,
            reasoning_effort: None,
            extra_body: BTreeMap::new(),
        }
    }

    #[test]
    fn draft_dispatch_digest_covers_effective_http_settings_without_exposing_them() {
        let router = http_test_router("http://127.0.0.1:1/private-draft-endpoint");
        let initial_runtime = router.runtime.read().unwrap().clone();
        let before = router.draft_dispatch_snapshot("mature").unwrap();
        let encoded = serde_json::to_string(&before).unwrap();
        assert_eq!(before.configuration_digest.len(), 64);
        assert!(!encoded.contains("private-draft-endpoint"));

        let mut settings_changed = initial_runtime.clone();
        let route = settings_changed.routes.get_mut("draft").unwrap();
        route.system_prompt = "A different private system prompt".into();
        route.top_p = Some(0.1);
        route.stop = vec!["private stop sequence".into()];
        route.extra_body.insert(
            "private_extra".into(),
            serde_json::json!("a private setting"),
        );
        *router.runtime.write().unwrap() = settings_changed;
        let changed = router.draft_dispatch_snapshot("mature").unwrap();
        assert_eq!(changed.agent_id, before.agent_id);
        assert_ne!(changed.configuration_digest, before.configuration_digest);
        let encoded = serde_json::to_string(&changed).unwrap();
        assert!(!encoded.contains("private system prompt"));
        assert!(!encoded.contains("private stop sequence"));
        assert!(!encoded.contains("a private setting"));

        let mut model_changed = initial_runtime.clone();
        model_changed
            .agents
            .get_mut("test-agent")
            .unwrap()
            .config
            .model = "different-provider-model".into();
        *router.runtime.write().unwrap() = model_changed;
        let after = router.draft_dispatch_snapshot("mature").unwrap();
        assert_eq!(after.agent_id, before.agent_id);
        assert_ne!(after.configuration_digest, before.configuration_digest);
        assert!(
            !serde_json::to_string(&after)
                .unwrap()
                .contains("different-provider-model")
        );

        let mut refreshed = initial_runtime;
        refreshed.draft_dispatch_revision = "reloaded-config".into();
        refreshed
            .agents
            .get_mut("test-agent")
            .unwrap()
            .resolved_api_key = Some("do-not-record".into());
        *router.runtime.write().unwrap() = refreshed;
        let after = router.draft_dispatch_snapshot("mature").unwrap();
        assert_eq!(after.configuration_digest, before.configuration_digest);
        assert_ne!(after.runtime_revision, before.runtime_revision);
        assert!(
            !serde_json::to_string(&after)
                .unwrap()
                .contains("do-not-record")
        );
    }

    #[test]
    fn parse_grok_envelope_extracts_text_and_endturn_is_not_truncated() {
        let stdout = r#"{
            "text": "pong",
            "stopReason": "EndTurn",
            "sessionId": "abc",
            "requestId": "def",
            "thought": "reasoning..."
        }"#;
        let (text, truncated) = parse_grok_envelope(stdout, true).expect("envelope");
        assert_eq!(text, "pong");
        assert!(!truncated);
    }

    #[test]
    fn parse_grok_envelope_marks_non_endturn_as_truncated() {
        let stdout = r#"{ "text": "partial", "stopReason": "MaxTokens" }"#;
        let (text, truncated) = parse_grok_envelope(stdout, true).expect("envelope");
        assert_eq!(text, "partial");
        assert!(truncated);
    }

    #[test]
    fn parse_grok_envelope_surfaces_error_envelope() {
        let stdout =
            r#"{"type":"error","message":"Internal error: \"max_turns exceeded: limit is 1\""}"#;
        let err = parse_grok_envelope(stdout, false).expect_err("error envelope");
        let msg = err.to_string();
        assert!(msg.contains("grok CLI error"), "got: {msg}");
        assert!(msg.contains("max_turns exceeded"), "got: {msg}");
    }

    #[test]
    fn parse_grok_envelope_rejects_non_zero_exit_without_error_field() {
        // Defensive: grok shouldn't ever do this, but if it does we don't want
        // to silently return whatever stub text the envelope had.
        let stdout = r#"{ "text": "incomplete", "stopReason": "EndTurn" }"#;
        let err = parse_grok_envelope(stdout, false).expect_err("non-zero exit");
        assert!(err.to_string().contains("non-zero status"), "got: {err}");
    }

    #[test]
    fn parse_grok_envelope_rejects_empty_stdout() {
        let err = parse_grok_envelope("   \n", true).expect_err("empty stdout");
        assert!(err.to_string().contains("empty stdout"), "got: {err}");
    }

    #[test]
    fn parse_grok_envelope_rejects_missing_text_field() {
        let stdout = r#"{ "stopReason": "EndTurn" }"#;
        let err = parse_grok_envelope(stdout, true).expect_err("missing text");
        assert!(err.to_string().contains("missing 'text'"), "got: {err}");
    }

    #[test]
    fn parse_grok_envelope_rejects_invalid_json() {
        let err = parse_grok_envelope("not json at all", true).expect_err("invalid json");
        assert!(err.to_string().contains("not valid JSON"), "got: {err}");
    }

    #[test]
    fn grok_narrated_draft_text_recovers_the_trailing_json_payload() {
        // BUG 2 fixture: grok-4.5 puts short narration + tool-call chatter into
        // the envelope `.text` field, with the real JSON document at the tail.
        // The adapter returns `.text` verbatim (prose routes need it whole); the
        // downstream JSON seam (shared `extract_trailing_json_object`) recovers
        // the payload. Feeding the whole `.text` to serde directly reproduces
        // the live `expected value at line 1 column 1` failure first.
        let payload = "{\"full_text\":\"Mara stood watch at the Ash Gate.\",\"summary\":\"Mara watch\",\"tone\":\"grim\"}";
        let narrated_text = format!(
            "I'll pull Spindle canon first, then draft.\\nCalling search_bible for the Ash Gate.\\nFound it — drafting now.\\n\\n{payload}"
        );
        let stdout = serde_json::json!({
            "text": narrated_text,
            "stopReason": "EndTurn",
        })
        .to_string();

        let (text, truncated) = parse_grok_envelope(&stdout, true).expect("envelope parses");
        assert!(!truncated);

        // Direct serde parse of the narrated text fails the live way.
        let direct: Result<serde_json::Value, _> = serde_json::from_str(&text);
        let direct_err = direct.expect_err("narrated text must not parse directly");
        assert!(
            direct_err
                .to_string()
                .contains("expected value at line 1 column 1"),
            "expected the live failure class, got: {direct_err}"
        );

        // The shared seam recovers the trailing object.
        let recovered = spindle_core::model_output::extract_trailing_json_object(&text)
            .expect("trailing JSON recovered from narration");
        let value: serde_json::Value =
            serde_json::from_str(recovered).expect("recovered object parses");
        assert_eq!(value["full_text"], "Mara stood watch at the Ash Gate.");
        assert_eq!(value["summary"], "Mara watch");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_guarded_scene_uses_the_manifest_for_initial_and_continuation_commands() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("capture");
        std::fs::write(
            &script,
            r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --system-prompt-override) printf '%s' "$2" > "$0.system"; shift ;;
        --prompt-file) cat "$2" > "$0.prompt"; shift ;;
    esac
    shift
done
printf '%s\n' '{"text":"fixture","stopReason":"EndTurn"}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = dir.path().join("spindle.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "pull"
name = "Local fixture"
provider = "grok-cli"
endpoint = "{}"
model = "fixture"
ratings = ["general"]
[[routing]]
route = "draft"
agent = "pull"
"#,
                script.display()
            ),
        )
        .unwrap();
        let router = ModelRouter::local_only();
        router.configure(config.to_str()).unwrap();
        let context = RequestContext {
            project_id: Some("proj".into()),
            prompt_template_id: Some(HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID.into()),
            ..Default::default()
        };
        let original = "The approved scene manifest.";
        router
            .test_agent_with_context(
                "pull",
                Some(original),
                Some("draft"),
                Some("general"),
                Some(context.clone()),
            )
            .await
            .unwrap();
        let captured =
            |suffix: &str| std::fs::read_to_string(script.with_extension(suffix)).unwrap();
        let initial = captured("system");
        assert_eq!(captured("prompt"), original);
        let partial = r#"{"full_text":"The tide"#;
        router
            .complete_continuation("draft", Some("general"), Some(&context), original, partial)
            .await
            .unwrap();
        let resume = captured("prompt");
        assert_eq!(captured("system"), initial);
        for required in [
            "set_active_project",
            "branch_id",
            "prepare_scene_request",
            "approved_context",
            "JSON",
        ] {
            assert!(
                initial.contains(required),
                "missing {required} in {initial}"
            );
        }
        for forbidden in [
            "get_scene_context",
            "get_chapter_briefing",
            "search_bible",
            "Return the prose only",
        ] {
            assert!(!initial.contains(forbidden), "{initial}");
        }
        assert!(resume.contains(original) && resume.contains(partial));
        assert!(
            resume.contains("JSON") && !resume.contains("continuing prose"),
            "{resume}"
        );
    }

    #[test]
    fn grok_host_supplied_harness_json_stays_with_the_provided_material() {
        let route = grok_draft_route();
        for id in [
            HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID,
            HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID,
            HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID,
        ] {
            let context = RequestContext {
                project_id: Some("proj".into()),
                prompt_template_id: Some(id.into()),
                ..Default::default()
            };
            let system = grok_system_prompt(&route, Some("general"), Some(&context));
            assert!(
                system.contains("JSON") && !system.contains("set_active_project"),
                "{id}: {system}"
            );
            assert!(!system.contains("get_scene_context"));
        }
    }

    #[test]
    fn grok_guarded_and_ordinary_drafts_keep_their_own_context_instructions() {
        let route = grok_draft_route();
        let mut context = RequestContext {
            project_id: Some("proj".into()),
            prompt_template_id: Some(HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID.into()),
            ..Default::default()
        };
        let guarded = grok_system_prompt(&route, Some("explicit"), Some(&context));
        assert!(guarded.contains(&route.system_prompt));
        assert!(guarded.contains(EXPLICIT_DRAFT_SYSTEM_APPENDIX));
        assert!(guarded.contains("approved_context"));
        assert!(guarded.contains("research_pack_for_scene") && guarded.contains("exact scene"));
        context.prompt_template_id = None;
        let regular = grok_system_prompt(&route, Some("general"), Some(&context));
        assert!(regular.contains(GROK_MCP_USAGE_HINT) && regular.contains("project_id: proj"));
    }

    #[test]
    fn grok_system_prompt_layers_route_explicit_appendix_and_hint() {
        let route = grok_draft_route();
        let prompt = grok_system_prompt(&route, Some("explicit"), None);
        assert!(prompt.contains("You are the drafting model."));
        assert!(prompt.contains("Explicit-rating drafting directive"));
        assert!(prompt.contains("set_active_project"));
        assert!(prompt.contains("Do not invoke any write tools"));
    }

    #[test]
    fn grok_system_prompt_includes_spindle_context_block() {
        let route = grok_draft_route();
        let context = RequestContext {
            project_id: Some("proj-xyz".to_string()),
            book_id: Some("book-1".to_string()),
            chapter_id: Some("ch-04".to_string()),
            scene_id: Some("sc-021".to_string()),
            ..Default::default()
        };
        let prompt = grok_system_prompt(&route, Some("explicit"), Some(&context));
        assert!(prompt.contains("Spindle Context"));
        assert!(prompt.contains("project_id: proj-xyz"));
        assert!(prompt.contains("book_id: book-1"));
        assert!(prompt.contains("chapter_id: ch-04"));
        assert!(prompt.contains("scene_id: sc-021"));
        assert!(prompt.contains("set_active_project with this id FIRST"));
    }

    #[test]
    fn grok_system_prompt_omits_context_block_when_empty() {
        let route = grok_draft_route();
        let empty = RequestContext::default();
        let prompt = grok_system_prompt(&route, None, Some(&empty));
        // The block header is what we look for: the hint itself mentions
        // "Spindle Context block below" so we can't search for that phrase.
        assert!(!prompt.contains("Spindle Context (required for MCP bootstrap)"));
        assert!(!prompt.contains("project_id:"));
    }

    #[test]
    fn grok_system_prompt_omits_explicit_appendix_for_non_draft_routes() {
        let mut route = grok_draft_route();
        route.route_name = "review".to_string();
        let prompt = grok_system_prompt(&route, Some("explicit"), None);
        assert!(!prompt.contains("Explicit-rating drafting directive"));
    }

    #[test]
    fn build_grok_continuation_prompt_embeds_prior_output_and_resume_instruction() {
        let prompt = build_grok_continuation_prompt(
            "Draft an explicit reunion scene.",
            "She crossed the room and reached for him,",
            None,
        );
        assert!(prompt.contains("only the continuing prose"));
        assert!(prompt.contains("Draft an explicit reunion scene."));
        assert!(prompt.contains("She crossed the room and reached for him,"));
        assert!(prompt.contains("Continue exactly where the prior output stopped"));
        assert!(prompt.contains("Do not repeat any prior text"));
    }

    #[test]
    fn adapter_kind_for_grok_cli_provider_overrides_endpoint_sniffing() {
        let agent = ConfiguredAgent {
            tokenizer: None,
            id: "grok-local".to_string(),
            name: "Local Grok".to_string(),
            provider: "grok-cli".to_string(),
            // Endpoint is a binary name, not an HTTP URL — verify provider wins.
            endpoint: "grok".to_string(),
            model: "grok-4".to_string(),
            api_key_env: None,
            max_context: None,
            ratings: vec!["explicit".to_string()],
            quality_tier: None,
            capabilities: Vec::new(),
            notes: None,
            effort: Some("high".to_string()),
            max_turns: Some(250),
            agent_profile: Some("spindle-scene-writer".to_string()),
            working_directory: None,
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
            extra_args: Vec::new(),
            reasoning_effort: None,
            extra_body: None,
        };
        assert_eq!(adapter_kind_for_agent(&agent), "grok");
    }

    #[test]
    fn adapter_kind_for_non_grok_provider_still_sniffs_endpoint() {
        let mut agent = ConfiguredAgent {
            tokenizer: None,
            id: "x".to_string(),
            name: "x".to_string(),
            provider: "openai-compatible".to_string(),
            endpoint: "http://localhost:11434/v1".to_string(),
            model: "m".to_string(),
            api_key_env: None,
            max_context: None,
            ratings: Vec::new(),
            quality_tier: None,
            capabilities: Vec::new(),
            notes: None,
            effort: None,
            max_turns: None,
            agent_profile: None,
            working_directory: None,
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
            extra_args: Vec::new(),
            reasoning_effort: None,
            extra_body: None,
        };
        assert_eq!(adapter_kind_for_agent(&agent), "http");
        agent.endpoint = "/usr/local/bin/local-model".to_string();
        assert_eq!(adapter_kind_for_agent(&agent), "local");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_emits_live_diagnostics_before_completion() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::fs::PermissionsExt;
        use std::process::Stdio;

        const CONFIG: &str = "SPINDLE_B2_GROK_DIAGNOSTIC_FIXTURE";
        const SENTINEL: &str = "fixture grok stderr before response";
        if let Ok(path) = std::env::var(CONFIG) {
            let router = ModelRouter::local_only();
            router.configure(Some(&path)).unwrap();
            let response = tokio::time::timeout(
                Duration::from_secs(15),
                router.complete(&ModelRequest {
                    route: "draft".into(),
                    prompt: "local fixture".into(),
                    rating: Some("general".into()),
                    context: None,
                }),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(response.output, "fixture grok output");
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("local-grok.sh");
        let release = tmp.path().join("release");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
printf '%s\n' '{SENTINEL}' >&2
while [ ! -f '{}' ]; do sleep 0.02; done
printf '%s\n' '{{"text":"fixture grok output","stopReason":"EndTurn"}}'
"#,
                release.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = tmp.path().join("spindle.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "local-grok"
name = "Local Grok fixture"
provider = "grok-cli"
endpoint = "{}"
model = "fixture"
ratings = ["general"]
[[routing]]
route = "draft"
agent = "local-grok"
"#,
                script.display()
            ),
        )
        .unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ai::tests::grok_emits_live_diagnostics_before_completion",
            ])
            .env(CONFIG, config)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        // The fixture cannot complete until we see its diagnostic. The child
        // bounds the model call, so process startup time is outside the test.
        let mut lines = Vec::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line == SENTINEL {
                std::fs::write(&release, "").unwrap();
            }
            lines.push(line);
        }
        let status = child.wait().unwrap();
        assert!(
            release.exists(),
            "Grok diagnostics were unavailable before completion: {lines:?}"
        );
        assert!(status.success(), "Grok child status {status}: {lines:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_overflow_prompt_uses_prompt_file_instead_of_argv() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("echo-head.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
if [ "$2" = "--prompt-file" ]; then
  head -c 8 "$3"
  printf ' FILE'
else
  printf 'ARGV'
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = tmp.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "cli-agent"
name = "CLI"
provider = "cli"
endpoint = "{}"
model = "cli"
ratings = ["general"]
[[routing]]
route = "draft"
agent = "cli-agent"
"#,
                script.display()
            ),
        )
        .unwrap();
        let router = ModelRouter::local_only();
        router.configure(config.to_str()).unwrap();
        let mut prompt = String::from("OVERFLOW");
        prompt.push_str(&"A".repeat(super::MAX_CLI_ARGV_PROMPT));
        let response = router
            .complete(&ModelRequest {
                route: "draft".into(),
                prompt,
                rating: Some("general".into()),
                context: None,
            })
            .await
            .unwrap();
        assert_eq!(
            response.output, "OVERFLOW FILE",
            "overflow must use --prompt-file so the body is not lost to ARG_MAX"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_endpoints_stay_scoped_to_the_cleared_agent() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        for name in ["general", "explicit"] {
            let path = tmp.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\nprintf '{name} endpoint'\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let config = tmp.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "general-agent"
name = "General"
provider = "cli"
endpoint = "{}/general"
model = "general"
ratings = ["general"]
[[agents]]
id = "explicit-agent"
name = "Explicit"
provider = "cli"
endpoint = "{}/explicit"
model = "explicit"
ratings = ["explicit"]
[[routing]]
route = "draft"
agent = "general-agent"
[[routing]]
route = "draft"
agent = "explicit-agent"
rating = "explicit"
"#,
                tmp.path().display(),
                tmp.path().display()
            ),
        )
        .unwrap();
        let router = ModelRouter::local_only();
        router.configure(config.to_str()).unwrap();
        let general = ModelRequest {
            route: "draft".into(),
            prompt: "general fixture".into(),
            rating: Some("general".into()),
            context: None,
        };
        let explicit = ModelRequest {
            rating: Some("explicit".into()),
            ..general.clone()
        };
        let (a, b) = tokio::join!(router.complete(&general), router.complete(&explicit));
        assert_eq!(a.unwrap().output, "general endpoint");
        assert_eq!(b.unwrap().output, "explicit endpoint");
    }

    #[tokio::test]
    async fn grok_cli_routing_resolves_through_per_rating_rule() {
        // End-to-end-ish: parse a config file with an explicit grok-cli
        // override on `draft`, confirm the resolved route has adapter_kind
        // = "grok" so requests would dispatch to run_grok. We don't actually
        // spawn grok here.
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "default-draft"
name = "Default draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[agents]]
id = "grok-local"
name = "Local Grok CLI"
provider = "grok-cli"
endpoint = "grok"
model = "grok-4"
ratings = ["safe", "mature", "explicit"]
effort = "high"
max_turns = 250
agent_profile = "spindle-scene-writer"

[[routing]]
route = "draft"
agent = "default-draft"

[[routing]]
route = "draft"
agent = "grok-local"
rating = "explicit"
"####,
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let routes = router.list_routes().expect("list routes");
        let explicit_draft = routes
            .iter()
            .find(|r| r.route_name == "draft" && r.adapter_kind == "grok")
            .expect("explicit draft route bound to grok adapter");
        assert_eq!(explicit_draft.model_name, "grok-local");

        let default_draft = routes
            .iter()
            .find(|r| r.route_name == "draft" && r.adapter_kind == "http")
            .expect("default draft route stays on http adapter");
        assert_eq!(default_draft.model_name, "default-draft");

        // list_route_bindings disambiguates the two draft entries via rating.
        let bindings = router.list_route_bindings().expect("list bindings");
        let default_binding = bindings
            .iter()
            .find(|b| b.route.route_name == "draft" && b.rating.is_none())
            .expect("default draft binding");
        assert_eq!(default_binding.route.adapter_kind, "http");
        let explicit_binding = bindings
            .iter()
            .find(|b| b.route.route_name == "draft" && b.rating.as_deref() == Some("explicit"))
            .expect("explicit-rated draft binding");
        assert_eq!(explicit_binding.route.adapter_kind, "grok");

        // routing_config exposes adapter_kind + caller_should_send_brief so
        // skills can pick a prompt strategy without joining against list_agents.
        let routing = router.routing_config().expect("routing config");
        let explicit_rule = routing
            .rules
            .iter()
            .find(|r| r.route_name == "draft" && r.rating.as_deref() == Some("explicit"))
            .expect("explicit rule surfaced");
        assert_eq!(explicit_rule.adapter_kind, "grok");
        assert!(explicit_rule.caller_should_send_brief);
        let default_rule = routing
            .rules
            .iter()
            .find(|r| r.route_name == "draft" && r.rating.is_none())
            .expect("default rule surfaced");
        assert_eq!(default_rule.adapter_kind, "http");
        assert!(!default_rule.caller_should_send_brief);
    }

    #[test]
    fn adapter_pulls_canon_via_mcp_classifies_grok_only() {
        // This is the generic taxonomy axis the scene-writer skill reads.
        // When future CLI-with-MCP adapters land, they should join this list
        // (and the skill's brief-vs-packed branching will adapt automatically).
        assert!(adapter_pulls_canon_via_mcp("grok"));
        assert!(!adapter_pulls_canon_via_mcp("http"));
        assert!(!adapter_pulls_canon_via_mcp("local"));
        assert!(!adapter_pulls_canon_via_mcp("cli"));
        assert!(!adapter_pulls_canon_via_mcp(""));
    }

    /// Wire-shape contract: `bible://config/routing` is rendered by
    /// `serde_json::to_string_pretty(&service.agent_routing_config()?)`, and
    /// the scene-writer skill reads the literal field names
    /// `caller_should_send_brief` and `adapter_kind` per rule. If anyone
    /// adds `#[serde(rename)]` to either field on `AgentRoutingRuleSummary`
    /// or removes a field, the skill's contract silently breaks. This test
    /// fails first, before that drift can ship.
    #[test]
    fn agent_routing_rule_summary_json_shape_carries_skill_contract_fields() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            r####"
[health_check]
enabled = false

[[agents]]
id = "default-draft"
name = "Default draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[agents]]
id = "grok-local"
name = "Local Grok"
provider = "grok-cli"
endpoint = "grok"
model = "grok-build"
ratings = ["safe", "mature", "explicit"]

[[routing]]
route = "draft"
agent = "default-draft"

[[routing]]
route = "draft"
agent = "grok-local"
rating = "explicit"
"####,
        )
        .expect("write config");

        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let routing = router.routing_config().expect("routing config");
        let json = serde_json::to_string(&routing).expect("serialize routing config");

        // Field names the skill reads. A rename/removal breaks the contract.
        assert!(
            json.contains("\"caller_should_send_brief\""),
            "wire shape missing caller_should_send_brief: {json}"
        );
        assert!(
            json.contains("\"adapter_kind\""),
            "wire shape missing adapter_kind: {json}"
        );

        // Values must flip correctly per rule.
        let value: serde_json::Value = serde_json::from_str(&json).expect("re-parse routing json");
        let rules = value
            .get("rules")
            .and_then(|v| v.as_array())
            .expect("rules array");

        let explicit_rule = rules
            .iter()
            .find(|r| {
                r.get("route_name").and_then(|v| v.as_str()) == Some("draft")
                    && r.get("rating").and_then(|v| v.as_str()) == Some("explicit")
            })
            .expect("explicit rule on the wire");
        assert_eq!(
            explicit_rule.get("adapter_kind").and_then(|v| v.as_str()),
            Some("grok")
        );
        assert_eq!(
            explicit_rule
                .get("caller_should_send_brief")
                .and_then(|v| v.as_bool()),
            Some(true)
        );

        let default_rule = rules
            .iter()
            .find(|r| {
                r.get("route_name").and_then(|v| v.as_str()) == Some("draft")
                    && r.get("rating").is_none_or(|v| v.is_null())
            })
            .expect("default rule on the wire");
        assert_eq!(
            default_rule.get("adapter_kind").and_then(|v| v.as_str()),
            Some("http")
        );
        assert_eq!(
            default_rule
                .get("caller_should_send_brief")
                .and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    /// Wire-shape contract for `bible://system/model-routes` — same drift
    /// guard, this time on `ModelRouteSummary`. Constructs the summary
    /// directly (the service-level transformation is trivial) and asserts
    /// the JSON carries the fields and values the skill contract requires.
    #[test]
    fn model_route_summary_json_shape_carries_skill_contract_fields() {
        use spindle_core::models::ModelRouteSummary;

        let summary = ModelRouteSummary {
            route_name: "draft".to_string(),
            adapter_kind: "grok".to_string(),
            model_name: "grok-local".to_string(),
            purpose: "configured route for Local Grok".to_string(),
            rating: Some("explicit".to_string()),
            caller_should_send_brief: true,
        };
        let json = serde_json::to_string(&summary).expect("serialize route summary");

        assert!(
            json.contains("\"adapter_kind\":\"grok\""),
            "missing adapter_kind=grok: {json}"
        );
        assert!(
            json.contains("\"caller_should_send_brief\":true"),
            "missing caller_should_send_brief=true: {json}"
        );
        assert!(
            json.contains("\"rating\":\"explicit\""),
            "missing rating=explicit: {json}"
        );

        // And the false branch: stateless HTTP adapter, no rating override.
        let http_default = ModelRouteSummary {
            route_name: "draft".to_string(),
            adapter_kind: "http".to_string(),
            model_name: "default-draft".to_string(),
            purpose: "configured route for Default Draft".to_string(),
            rating: None,
            caller_should_send_brief: false,
        };
        let json = serde_json::to_string(&http_default).expect("serialize http route");
        assert!(
            json.contains("\"adapter_kind\":\"http\""),
            "missing http adapter_kind: {json}"
        );
        assert!(
            json.contains("\"caller_should_send_brief\":false"),
            "missing caller_should_send_brief=false: {json}"
        );
        // `rating: None` skips serialization via skip_serializing_if; should
        // NOT appear on the wire for default rules.
        assert!(
            !json.contains("\"rating\""),
            "rating=None should be omitted: {json}"
        );
    }

    /// Doc-drift guard for the scene-writer skill: the skill references
    /// `caller_should_send_brief` and `adapter_kind` by name. If anyone
    /// renames the field on the Rust side, the test above catches it; this
    /// one catches the reverse — someone editing the skill markdown and
    /// dropping the field reference (or using a stale name).
    #[test]
    fn scene_writer_skill_references_brief_contract_field_names() {
        // crates/spindle-adapters/src/ai.rs lives at
        // {workspace_root}/crates/spindle-adapters/src/ai.rs, so the skill
        // file is at ../../../skills/scene-writer/SKILL.md from CARGO_MANIFEST_DIR.
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let skill_path =
            std::path::Path::new(manifest_dir).join("../../skills/scene-writer/SKILL.md");
        let skill = std::fs::read_to_string(&skill_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", skill_path.display()));
        assert!(
            skill.contains("caller_should_send_brief"),
            "scene-writer skill must reference caller_should_send_brief"
        );
        assert!(
            skill.contains("adapter_kind"),
            "scene-writer skill must reference adapter_kind"
        );
        assert!(
            skill.contains("bible://config/routing"),
            "scene-writer skill must point callers at bible://config/routing"
        );
    }

    // ---- T-108: config lint + draft-route preflight ----

    fn write_fixture(dir: &tempfile::TempDir, contents: &str) -> String {
        let config_path = dir.path().join("spindle.toml");
        std::fs::write(&config_path, contents).expect("write fixture");
        config_path.display().to_string()
    }

    #[test]
    fn configure_warns_and_normalizes_capitalized_agent_rating() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "explicit-agent"
name = "Explicit Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "uncensored"
ratings = ["Explicit"]

[[routing]]
route = "draft"
agent = "explicit-agent"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        assert_eq!(output.source_path.as_deref(), Some(path.as_str()));
        assert!(
            output.warnings.iter().any(|w| {
                w.contains("explicit-agent") && w.contains("Explicit") && w.contains("explicit")
            }),
            "expected rating-casing normalization warning, got {:?}",
            output.warnings
        );

        // Case-insensitive coverage: scene needs `explicit`, agent declares
        // `Explicit` — the preflight must treat that as covered.
        let preflight = router.draft_route_preflight("explicit").expect("preflight");
        assert_eq!(
            preflight.problem, None,
            "expected covered, got {preflight:?}"
        );
    }

    #[test]
    fn configure_warns_on_unknown_agent_rating_token() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "spicy-agent"
name = "Spicy Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["spicy"]

[[routing]]
route = "draft"
agent = "spicy-agent"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            output.warnings.iter().any(|w| {
                w.contains("unknown rating") && w.contains("spicy-agent") && w.contains("spicy")
            }),
            "expected unknown-rating warning naming agent + token, got {:?}",
            output.warnings
        );
    }

    #[test]
    fn configure_warns_once_on_literal_duplicate_routing_triple() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "agent-a"
name = "Agent A"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"

[[routing]]
route = "draft"
agent = "agent-a"
rating = "explicit"

[[routing]]
route = "draft"
agent = "agent-a"
rating = "explicit"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        let dup_warnings = output
            .warnings
            .iter()
            .filter(|w| w.contains("duplicate routing rule"))
            .count();
        assert_eq!(
            dup_warnings, 1,
            "expected exactly one duplicate warning, got {:?}",
            output.warnings
        );
    }

    #[test]
    fn configure_does_not_warn_on_base_plus_rated_override_for_same_route_agent() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "agent-a"
name = "Agent A"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"

[[routing]]
route = "draft"
agent = "agent-a"

[[routing]]
route = "draft"
agent = "agent-a"
rating = "explicit"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.contains("duplicate routing rule")),
            "base rule + rated override must not warn, got {:?}",
            output.warnings
        );
    }

    // ── Item 2: import-chair clearance advisory ────────────────────────────
    // Import routes are NOT rating-gated (ratings don't exist pre-import), so the
    // guard is INFORMED CONFIGURATION, not gating. Heuristic nudge: the operator
    // works with explicit content SOMEWHERE (another configured agent declares
    // "explicit") but their import chair does NOT — warn (advisory, not error)
    // that the import agent may need to see the full explicit manuscript.

    #[test]
    fn configure_warns_when_import_agent_not_explicit_but_another_agent_is() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "import-tame"
name = "Import Tame"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen"]

[[agents]]
id = "explicit-drafter"
name = "Explicit Drafter"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["explicit"]

[[routing]]
route = "import_extract"
agent = "import-tame"

[[routing]]
route = "draft"
agent = "explicit-drafter"
rating = "explicit"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        let import_advisories: Vec<_> = output
            .warnings
            .iter()
            .filter(|w| w.contains("import routes are not rating-gated"))
            .collect();
        assert_eq!(
            import_advisories.len(),
            1,
            "expected one import-chair advisory naming the boundary, got {:?}",
            output.warnings
        );
        let msg = import_advisories[0];
        assert!(
            msg.contains("import-tame"),
            "advisory must name the uncleared import agent: {msg}"
        );
        assert!(
            msg.contains("full manuscript"),
            "advisory must name the trust boundary (full manuscript): {msg}"
        );
    }

    #[test]
    fn configure_does_not_warn_when_import_agent_is_explicit_cleared() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "import-explicit"
name = "Import Explicit"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen", "mature", "explicit"]

[[agents]]
id = "explicit-drafter"
name = "Explicit Drafter"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["explicit"]

[[routing]]
route = "import_synthesize"
agent = "import-explicit"

[[routing]]
route = "draft"
agent = "explicit-drafter"
rating = "explicit"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.contains("import routes are not rating-gated")),
            "an explicit-cleared import chair must not warn, got {:?}",
            output.warnings
        );
    }

    #[test]
    fn configure_does_not_warn_when_no_agent_works_with_explicit() {
        // No configured agent declares "explicit", so there is no explicit work
        // anywhere — the import chair being tame is fine; no nudge.
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "import-tame"
name = "Import Tame"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen"]

[[agents]]
id = "mature-drafter"
name = "Mature Drafter"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen", "mature"]

[[routing]]
route = "import_extract"
agent = "import-tame"

[[routing]]
route = "draft"
agent = "mature-drafter"
"####,
        );

        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.contains("import routes are not rating-gated")),
            "no explicit work anywhere means no import advisory, got {:?}",
            output.warnings
        );
    }

    // ── Opt-in import → explicit offload (route_import_to_explicit) ────────
    // Import routes dispatch rating: None and are exempt from the rating gate, so
    // a rating-based explicit offload never engages for them. With the opt-in
    // flag, import resolves to the explicit-cleared offload agent (the `draft`
    // explicit chair) instead of the tame default — keeping un-rated manuscript
    // prose off a stricter provider (e.g. Qwen).

    fn import_offload_fixture(flag: bool) -> String {
        format!(
            r####"
route_import_to_explicit = {flag}

[health_check]
enabled = false

[[agents]]
id = "import-tame"
name = "Import Tame"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "tame-model"
ratings = ["general", "teen"]

[[agents]]
id = "explicit-drafter"
name = "Explicit Drafter"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "explicit-model"
ratings = ["explicit"]

[[routing]]
route = "import_extract"
agent = "import-tame"

[[routing]]
route = "draft"
agent = "explicit-drafter"
rating = "explicit"
"####
        )
    }

    #[test]
    fn import_routes_to_explicit_offload_when_flag_enabled() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(&temp, &import_offload_fixture(true));
        router.configure(Some(&path)).expect("configure");

        let runtime = router.runtime.read().unwrap();
        let route =
            resolve_route(&runtime, "import_extract", None).expect("import_extract must resolve");
        assert_eq!(
            route.model_name, "explicit-drafter",
            "with the flag, import must follow the explicit offload chair"
        );
    }

    #[test]
    fn import_uses_default_chair_when_flag_disabled() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(&temp, &import_offload_fixture(false));
        router.configure(Some(&path)).expect("configure");

        let runtime = router.runtime.read().unwrap();
        let route =
            resolve_route(&runtime, "import_extract", None).expect("import_extract must resolve");
        assert_eq!(
            route.model_name, "import-tame",
            "without the flag, import keeps its configured default chair"
        );
    }

    #[test]
    fn import_prefers_route_specific_explicit_override_over_draft_chair() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
route_import_to_explicit = true

[health_check]
enabled = false

[[agents]]
id = "import-tame"
name = "Import Tame"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "tame-model"
ratings = ["general", "teen"]

[[agents]]
id = "import-explicit"
name = "Import Explicit"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "import-explicit-model"
ratings = ["explicit"]

[[agents]]
id = "explicit-drafter"
name = "Explicit Drafter"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "explicit-model"
ratings = ["explicit"]

[[routing]]
route = "import_extract"
agent = "import-tame"

[[routing]]
route = "import_extract"
agent = "import-explicit"
rating = "explicit"

[[routing]]
route = "draft"
agent = "explicit-drafter"
rating = "explicit"
"####,
        );
        router.configure(Some(&path)).expect("configure");

        let runtime = router.runtime.read().unwrap();
        let route =
            resolve_route(&runtime, "import_extract", None).expect("import_extract must resolve");
        assert_eq!(
            route.model_name, "import-explicit",
            "a route-specific explicit override wins over the draft chair"
        );
    }

    #[test]
    fn flag_suppresses_import_chair_advisory() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(&temp, &import_offload_fixture(true));
        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.contains("import routes are not rating-gated")),
            "flag enabled means the import-chair concern is handled, got {:?}",
            output.warnings
        );
    }

    #[test]
    fn advisory_suggests_the_flag_when_disabled() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(&temp, &import_offload_fixture(false));
        let output = router.configure(Some(&path)).expect("configure");
        assert!(
            output
                .warnings
                .iter()
                .any(|w| w.contains("route_import_to_explicit")),
            "advisory must point at the opt-in flag, got {:?}",
            output.warnings
        );
    }

    #[test]
    fn draft_preflight_flags_missing_api_key_with_env_name_only() {
        // A var name unique to this test that must not be set.
        let env_var = "SPINDLE_T108_MISSING_KEY_ENV";
        // Guard: ensure the environment really lacks it.
        assert!(
            std::env::var(env_var).is_err(),
            "test precondition: {env_var} must be unset"
        );
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            &format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "keyed-agent"
name = "Keyed Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
api_key_env = "{env_var}"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "keyed-agent"
"####
            ),
        );

        router.configure(Some(&path)).expect("configure");
        let preflight = router.draft_route_preflight("explicit").expect("preflight");
        assert_eq!(preflight.agent_id.as_deref(), Some("keyed-agent"));
        match &preflight.problem {
            Some(DraftRoutePreflightProblem::MissingApiKey { env_var: reported }) => {
                assert_eq!(reported, env_var);
            }
            other => panic!("expected MissingApiKey, got {other:?}"),
        }
    }

    #[test]
    fn draft_preflight_flags_rating_not_covered() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "tame-agent"
name = "Tame Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen"]

[[routing]]
route = "draft"
agent = "tame-agent"
"####,
        );

        router.configure(Some(&path)).expect("configure");
        let preflight = router.draft_route_preflight("explicit").expect("preflight");
        assert_eq!(preflight.agent_id.as_deref(), Some("tame-agent"));
        assert_eq!(
            preflight.problem,
            Some(DraftRoutePreflightProblem::RatingNotCovered)
        );

        // A rating the agent covers must pass.
        let covered = router.draft_route_preflight("general").expect("preflight");
        assert_eq!(covered.problem, None, "general should be covered");
    }

    #[test]
    fn draft_preflight_ignores_builtin_local_route() {
        // local_only() has no external agents; the built-in draft route serves
        // every rating and must never be flagged.
        let router = ModelRouter::local_only();
        let preflight = router.draft_route_preflight("explicit").expect("preflight");
        assert_eq!(preflight.agent_id, None);
        assert_eq!(preflight.problem, None);
    }

    #[test]
    fn mine_fallback_preflight_covered_when_review_covers_rating() {
        // Mining's fallback ladder is mine → review (evolution §2.3). With NO
        // `mine` route but a `review` route whose agent covers the rating, the
        // fallback preflight is satisfied — the pass will resolve via review.
        let router = cleared_route_router(&["general", "explicit"]);
        assert!(
            router
                .mine_fallback_preflight("explicit")
                .expect("preflight")
                .is_none()
        );
        assert!(
            router
                .mine_fallback_preflight("general")
                .expect("preflight")
                .is_none()
        );
    }

    #[test]
    fn mine_fallback_preflight_flags_rating_no_route_covers() {
        // A `review` route whose agent covers only general leaves `explicit`
        // uncovered by both mine (absent) and review — the fallback ladder is
        // exhausted, so the preflight reports a problem.
        let router = cleared_route_router(&["general"]);
        assert!(
            router
                .mine_fallback_preflight("general")
                .expect("preflight")
                .is_none()
        );
        assert!(
            router
                .mine_fallback_preflight("explicit")
                .expect("preflight")
                .is_some(),
            "explicit is covered by neither mine nor review"
        );
    }

    #[test]
    fn mine_fallback_preflight_ignores_builtin_local_route() {
        // local_only() resolves both mine and review to the built-in local
        // route, which serves every rating and is never flagged.
        let router = ModelRouter::local_only();
        assert!(
            router
                .mine_fallback_preflight("explicit")
                .expect("preflight")
                .is_none()
        );
    }

    // ── Style-refresh source-side rating discipline (evolution §3.9 / §4) ────

    #[test]
    fn route_clears_rating_true_for_builtin_local_route() {
        // A built-in local style_analyze route serves every rating.
        let router = ModelRouter::local_only();
        assert!(
            router
                .route_clears_rating("style_analyze", "explicit")
                .expect("route clears")
        );
    }

    #[test]
    fn route_clears_rating_false_when_style_agent_lacks_explicit() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "style-agent"
name = "Style Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "styler"
ratings = ["general", "teen"]

[[routing]]
route = "style_analyze"
agent = "style-agent"
"####,
        );
        router.configure(Some(&path)).expect("configure");
        assert!(
            !router
                .route_clears_rating("style_analyze", "explicit")
                .expect("route clears"),
            "style route agent without explicit is NOT cleared"
        );
        assert!(
            router
                .route_clears_rating("style_analyze", "general")
                .expect("route clears"),
            "style route agent WITH general IS cleared"
        );
    }

    #[test]
    fn route_clears_rating_true_when_style_agent_declares_explicit() {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let path = write_fixture(
            &temp,
            r####"
[health_check]
enabled = false

[[agents]]
id = "style-agent"
name = "Style Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "styler"
ratings = ["general", "explicit"]

[[routing]]
route = "style_analyze"
agent = "style-agent"
"####,
        );
        router.configure(Some(&path)).expect("configure");
        assert!(
            router
                .route_clears_rating("style_analyze", "explicit")
                .expect("route clears"),
            "style route agent declaring explicit IS cleared"
        );
    }

    // ── Rating-gated dispatch chokepoint (evolution §4 rules 1-2) ────────────

    /// Router whose `review` route resolves, for the given rating, to an agent
    /// covering the ratings in `review_ratings`. A `draft` route is also present
    /// so the constant's membership can be exercised.
    fn cleared_route_router(review_ratings: &[&str]) -> ModelRouter {
        let router = ModelRouter::default();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        let ratings_toml = review_ratings
            .iter()
            .map(|r| format!("\"{r}\""))
            .collect::<Vec<_>>()
            .join(", ");
        std::fs::write(
            &config_path,
            format!(
                r####"
[health_check]
enabled = false

[[agents]]
id = "reviewer"
name = "Reviewer"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "reviewer-model"
ratings = [{ratings_toml}]

[[routing]]
route = "review"
agent = "reviewer"

[[routing]]
route = "mine"
agent = "reviewer"

[[routing]]
route = "extract"
agent = "reviewer"

[[routing]]
route = "draft"
agent = "reviewer"
"####
            ),
        )
        .expect("write config");
        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");
        router
    }

    #[tokio::test]
    async fn dispatch_recorder_captures_rejection_for_uncleared_explicit_prose() {
        // The recording seam (evolution §4 rule 2): a `mine` request at an
        // explicit rating whose agent covers only general must be REFUSED at the
        // gate and recorded as a Rejection — never a Dispatch. Network-free: the
        // gate rejects before any adapter call.
        let router = cleared_route_router(&["general"]);
        let log = router
            .install_dispatch_recorder()
            .expect("install recorder");
        let err = router
            .complete(&ModelRequest {
                route: "mine".to_string(),
                prompt: "explicit prose that must not leave".to_string(),
                rating: Some("explicit".to_string()),
                context: None,
            })
            .await
            .expect_err("uncleared explicit mine must be refused at the gate");
        assert!(
            err.downcast_ref::<RouteClearanceError>().is_some(),
            "the typed clearance error must be preserved through anyhow"
        );
        let records = log.lock().unwrap().clone();
        assert_eq!(records.len(), 1, "exactly one record: {records:?}");
        match &records[0] {
            DispatchRecord::Rejection {
                route,
                rating,
                error,
            } => {
                assert_eq!(route, "mine");
                assert_eq!(rating.as_deref(), Some("explicit"));
                assert!(error.contains("not cleared"), "error text: {error}");
            }
            other => panic!("expected a Rejection, got {other:?}"),
        }
        // The seam observed no Dispatch — the prose never left for the agent.
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, DispatchRecord::Dispatch { .. })),
            "no dispatch may be recorded for a refused request: {records:?}"
        );
    }

    #[tokio::test]
    async fn dispatch_recorder_captures_dispatch_post_gate_for_cleared_prose() {
        // A `mine` request whose agent covers the rating clears the gate and is
        // recorded as a Dispatch BEFORE the adapter runs. The subsequent HTTP
        // call has no server and errors, but the post-gate record is already
        // written — proving the seam observes cleared dispatches (a leak would
        // therefore surface as a Dispatch to an uncleared agent).
        let router = cleared_route_router(&["general", "explicit"]);
        let log = router
            .install_dispatch_recorder()
            .expect("install recorder");
        let _ = router
            .complete(&ModelRequest {
                route: "mine".to_string(),
                prompt: "cleared explicit prose".to_string(),
                rating: Some("explicit".to_string()),
                context: None,
            })
            .await; // network error is fine; the record precedes dispatch.
        let records = log.lock().unwrap().clone();
        let dispatch = records
            .iter()
            .find_map(|r| match r {
                DispatchRecord::Dispatch {
                    route,
                    agent,
                    rating,
                    prompt,
                } => Some((route, agent, rating, prompt)),
                _ => None,
            })
            .expect("a cleared request must record a Dispatch");
        assert_eq!(dispatch.0, "mine");
        assert_eq!(dispatch.1, "reviewer", "resolved external agent id");
        assert_eq!(dispatch.2.as_deref(), Some("explicit"));
        assert!(dispatch.3.contains("cleared explicit prose"));
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, DispatchRecord::Rejection { .. })),
            "a cleared request must not record a Rejection: {records:?}"
        );
    }

    #[tokio::test]
    async fn independent_extract_never_dispatches_to_uncleared_agent() {
        let router = cleared_route_router(&["general"]);
        let log = router.install_dispatch_recorder().unwrap();
        let error = router
            .complete(&ModelRequest {
                route: "extract".into(),
                prompt: "private accepted scene".into(),
                rating: Some("explicit".into()),
                context: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<RouteClearanceError>(),
            Some(RouteClearanceError::RatingNotCovered { .. })
        ));
        let records = log.lock().unwrap();
        assert!(
            records.iter().any(
                |r| matches!(r, DispatchRecord::Rejection { route, .. } if route == "extract")
            )
        );
        assert!(
            !records
                .iter()
                .any(|r| matches!(r, DispatchRecord::Dispatch { .. }))
        );
    }

    #[test]
    fn prose_bearing_routes_constant_includes_independent_extraction() {
        assert_eq!(
            PROSE_BEARING_ROUTES,
            &[
                "draft",
                "mine",
                "extract",
                "line_edit",
                "reader_sim",
                "review",
                "continuity_semantic"
            ]
        );
    }

    #[test]
    fn resolve_cleared_route_passes_through_when_agent_covers_rating() {
        let router = cleared_route_router(&["mature", "explicit"]);
        let runtime = router.runtime.read().unwrap().clone();
        let route = resolve_cleared_route(&runtime, "review", Some("explicit"))
            .expect("explicit review is cleared");
        assert_eq!(route.model_name, "reviewer");
    }

    #[test]
    fn resolve_cleared_route_errors_rating_not_covered_when_agent_lacks_rating() {
        // Agent covers only general/teen; an explicit review must be rejected.
        let router = cleared_route_router(&["general", "teen"]);
        let runtime = router.runtime.read().unwrap().clone();
        let err = resolve_cleared_route(&runtime, "review", Some("explicit"))
            .expect_err("explicit not covered");
        match err {
            RouteClearanceError::RatingNotCovered {
                route,
                rating,
                agent_id,
            } => {
                assert_eq!(route, "review");
                assert_eq!(rating, "explicit");
                assert_eq!(agent_id, "reviewer");
            }
            other => panic!("expected RatingNotCovered, got {other:?}"),
        }
    }

    #[test]
    fn resolve_cleared_route_errors_no_route_when_unresolvable() {
        let router = cleared_route_router(&["explicit"]);
        let runtime = router.runtime.read().unwrap().clone();
        let err = resolve_cleared_route(&runtime, "reader_sim", Some("explicit"))
            .expect_err("no reader_sim route configured");
        assert!(matches!(err, RouteClearanceError::NoRoute { .. }));
    }

    #[test]
    fn resolve_cleared_route_passes_through_non_prose_route_without_rating_check() {
        // `research` is not prose-bearing: even a rating the agent does not
        // cover must pass through (no clearance check applies).
        let router = cleared_route_router(&["general"]);
        let runtime = router.runtime.read().unwrap().clone();
        // Add nothing; `research` falls back to the built-in local route which
        // resolves for any rating. The point is no RatingNotCovered is raised.
        let route = resolve_cleared_route(&runtime, "research", Some("explicit"))
            .expect("non-prose route passes through");
        assert_eq!(route.route_name, "research");
    }

    #[test]
    fn resolve_cleared_route_none_rating_is_passthrough() {
        let router = cleared_route_router(&["general"]);
        let runtime = router.runtime.read().unwrap().clone();
        // No rating supplied → no clearance check even for a prose route.
        let route =
            resolve_cleared_route(&runtime, "review", None).expect("None rating passes through");
        assert_eq!(route.model_name, "reviewer");
    }

    // ── Provider content-policy refusal detection (Qwen et al.) ────────────
    // A stricter provider safety classifier refusing a completion must surface
    // as a typed `ContentPolicyRefusal` callers can honest-skip on, never as a
    // generic error that aborts the whole mine/import operation.

    #[test]
    fn detects_provider_content_policy_refusal_wordings() {
        assert!(is_content_policy_refusal(
            r#"{"error":{"message":"Your request was rejected by content policy"}}"#
        ));
        assert!(is_content_policy_refusal(
            r#"{"error":{"code":"content_policy_violation"}}"#
        ));
        // DashScope / Qwen data-inspection wording.
        assert!(is_content_policy_refusal(
            r#"{"code":"DataInspectionFailed","message":"Input data may contain inappropriate content."}"#
        ));
        assert!(is_content_policy_refusal(
            "This request contains sensitive content."
        ));
    }

    #[test]
    fn ordinary_http_errors_are_not_content_policy_refusals() {
        assert!(!is_content_policy_refusal(r#"{"error":"invalid api key"}"#));
        assert!(!is_content_policy_refusal("model not found"));
        assert!(!is_content_policy_refusal(""));
    }

    #[test]
    fn http_completion_error_maps_refusal_to_typed_error() {
        let err = http_completion_error(
            reqwest::StatusCode::BAD_REQUEST,
            "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
            "import_extract",
            r#"{"code":"DataInspectionFailed"}"#,
        );
        let refusal = err
            .downcast_ref::<ContentPolicyRefusal>()
            .expect("typed refusal preserved through anyhow");
        assert_eq!(refusal.route, "import_extract");
        assert!(refusal.detail.contains("DataInspectionFailed"));
    }

    #[test]
    fn http_completion_error_keeps_generic_error_for_other_4xx() {
        let err = http_completion_error(
            reqwest::StatusCode::BAD_REQUEST,
            "https://example/v1/chat/completions",
            "mine",
            r#"{"error":"invalid api key"}"#,
        );
        assert!(
            err.downcast_ref::<ContentPolicyRefusal>().is_none(),
            "a non-policy 400 must stay a generic error"
        );
        assert!(err.to_string().contains("HTTP 400"));
    }

    #[test]
    fn analysis_appendix_present_on_explicit_mine_and_review_absent_on_draft() {
        let mut mine = grok_draft_route();
        mine.route_name = "mine".to_string();
        let mine_prompt = system_prompt_for_request(&mine, Some("explicit"));
        assert!(
            mine_prompt.contains(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX),
            "explicit mine gets the analysis appendix"
        );
        assert!(
            !mine_prompt.contains(EXPLICIT_DRAFT_SYSTEM_APPENDIX),
            "mine must NOT get the drafting appendix"
        );

        let mut review = grok_draft_route();
        review.route_name = "review".to_string();
        let review_prompt = system_prompt_for_request(&review, Some("explicit"));
        assert!(review_prompt.contains(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX));
        assert!(!review_prompt.contains(EXPLICIT_DRAFT_SYSTEM_APPENDIX));

        // Draft keeps ONLY the drafting appendix — never the analysis one.
        let draft = grok_draft_route();
        let draft_prompt = system_prompt_for_request(&draft, Some("explicit"));
        assert!(draft_prompt.contains(EXPLICIT_DRAFT_SYSTEM_APPENDIX));
        assert!(
            !draft_prompt.contains(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX),
            "draft must NOT get the analysis appendix"
        );
    }

    #[test]
    fn analysis_appendix_absent_for_non_explicit_prose_routes() {
        let mut review = grok_draft_route();
        review.route_name = "review".to_string();
        let mature = system_prompt_for_request(&review, Some("mature"));
        assert!(!mature.contains(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX));
        let none = system_prompt_for_request(&review, None);
        assert!(!none.contains(EXPLICIT_ANALYSIS_SYSTEM_APPENDIX));
    }

    /// Panic while holding an `RwLock` write guard on a second thread, so the
    /// lock stays poisoned for every later acquisition. Each test poisons a
    /// fresh router, so the sticky poison cannot leak across tests.
    fn poison_rwlock<T: Send + Sync>(lock: Arc<RwLock<T>>) {
        thread::scope(|s| {
            let handle = s.spawn(|| {
                let _guard = lock.write().unwrap();
                panic!("intentional lock poison for test");
            });
            assert!(handle.join().is_err(), "poisoning thread must panic");
        });
    }

    fn poison_mutex<T: Send + 'static>(lock: Arc<Mutex<T>>) {
        let handle = thread::spawn(move || {
            let _guard = lock.lock().unwrap();
            panic!("intentional lock poison for test");
        });
        assert!(handle.join().is_err(), "poisoning thread must panic");
    }

    #[test]
    fn poisoned_router_read_lock_returns_err_naming_the_lock() {
        let router = ModelRouter::local_only();
        poison_rwlock(router.runtime.clone());
        for (name, err) in [
            ("list_routes", router.list_routes().unwrap_err()),
            ("list_agents", router.list_agents().unwrap_err()),
            ("routing_config", router.routing_config().unwrap_err()),
            (
                "list_route_bindings",
                router.list_route_bindings().unwrap_err(),
            ),
            (
                "draft_preflight",
                router.draft_route_preflight("explicit").unwrap_err(),
            ),
            (
                "review_preflight",
                router.review_route_preflight("explicit").unwrap_err(),
            ),
            (
                "mine_preflight",
                router.mine_fallback_preflight("explicit").unwrap_err(),
            ),
            (
                "route_clears_rating",
                router.route_clears_rating("draft", "explicit").unwrap_err(),
            ),
            (
                "embedding_session",
                match router.embedding_session() {
                    Ok(_) => panic!("embedding_session must fail on poisoned lock"),
                    Err(err) => err,
                },
            ),
            ("embedding_version", router.embedding_version().unwrap_err()),
        ] {
            assert!(
                err.to_string().contains("model router read lock"),
                "{name} must name the poisoned lock, got: {err:?}"
            );
        }
        // The typed clearance path keeps its error type and names the lock.
        let err = router
            .check_route_clearance("draft", Some("explicit"))
            .unwrap_err();
        assert!(
            matches!(err, RouteClearanceError::LockPoisoned { .. }),
            "expected LockPoisoned, got: {err:?}"
        );
        assert!(
            err.to_string().contains("model router read lock"),
            "typed error must name the lock, got: {err:?}"
        );
    }

    #[test]
    fn poisoned_router_write_lock_returns_err_on_configure() {
        let router = ModelRouter::local_only();
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(&config_path, "[health_check]\nenabled = false\n").expect("write config");
        poison_rwlock(router.runtime.clone());
        let err = router
            .configure(Some(&config_path.display().to_string()))
            .unwrap_err();
        assert!(
            err.to_string().contains("model router write lock"),
            "configure must name the poisoned lock, got: {err:?}"
        );
    }

    #[test]
    fn poisoned_dispatch_log_mutex_returns_err_naming_the_lock() {
        let router = ModelRouter::local_only();
        let log = router.install_dispatch_recorder().unwrap();
        poison_mutex(log.clone());
        let err = router
            .record_dispatch(DispatchRecord::Dispatch {
                route: "draft".to_string(),
                agent: "builtin:local".to_string(),
                rating: None,
                prompt: "hello".to_string(),
            })
            .unwrap_err();
        assert!(
            err.to_string().contains("dispatch log lock"),
            "record must name the poisoned lock, got: {err:?}"
        );
    }

    #[test]
    fn poisoned_dispatch_log_rwlock_returns_err_naming_the_lock() {
        let router = ModelRouter::local_only();
        poison_rwlock(router.dispatch_log.clone());
        let err = router.install_dispatch_recorder().unwrap_err();
        assert!(
            err.to_string().contains("dispatch log write lock"),
            "install must name the poisoned lock, got: {err:?}"
        );
        let err = router
            .record_dispatch(DispatchRecord::Rejection {
                route: "draft".to_string(),
                rating: None,
                error: "test".to_string(),
            })
            .unwrap_err();
        assert!(
            err.to_string().contains("dispatch log read lock"),
            "record must name the poisoned lock, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn extract_route_honors_configured_max_tokens_unless_explicitly_bounded() {
        let (endpoint, captured, _server) = spawn_http_capture_server(vec![
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "{\"summary\":\"ok\"}"}, "finish_reason": "stop"}]
                })
                .to_string(),
            ),
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": "{\"summary\":\"bounded\"}"}, "finish_reason": "stop"}]
                })
                .to_string(),
            ),
        ]);
        let temp = tempfile::tempdir().expect("temp dir");
        let config_path = temp.path().join("spindle.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[health_check]
enabled = false

[[agents]]
id = "extractor"
name = "Extractor HTTP"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "test-model"
ratings = ["general", "explicit"]

[[routing]]
route = "extract"
agent = "extractor"
max_tokens = 4096
temperature = 0.2
"#
            ),
        )
        .expect("write config");
        let router = ModelRouter::local_only();
        router
            .configure(Some(&config_path.display().to_string()))
            .expect("configure router");

        let req = ModelRequest {
            route: "extract".to_string(),
            prompt: "Extract structured deltas.".to_string(),
            rating: Some("explicit".to_string()),
            context: None,
        };
        router.complete(&req).await.expect("unbounded extract");
        router
            .complete_bounded(&req, 2000)
            .await
            .expect("bounded extract");

        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let first: serde_json::Value =
            serde_json::from_str(&requests[0]).expect("first request json");
        let second: serde_json::Value =
            serde_json::from_str(&requests[1]).expect("second request json");
        assert_eq!(first["max_tokens"], 4096);
        assert_eq!(second["max_tokens"], 2000);
    }

    #[tokio::test]
    async fn decoupled_continuations_preserve_all_model_call_ids_after_stitching() {
        use spindle_core::models::{
            ContentRating, ContinueGenerationInput, CreateProjectInput, GetModelUsageInput,
            ReaderContract, SaveSceneDraftInput, TestAgentInput,
        };

        let (endpoint, server) = spawn_http_test_server(
            [
                ("She checked the", "length", 10),
                ("latch twice.", "length", 20),
                (" Then she left.", "stop", 30),
            ]
            .into_iter()
            .map(|(content, finish_reason, prompt_tokens)| {
                (
                    200,
                    serde_json::json!({
                        "choices": [{"message": {"content": content}, "finish_reason": finish_reason}],
                        "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": 5}
                    })
                    .to_string(),
                )
            })
            .collect(),
        );

        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("continuation_usage.db"))
            .await
            .unwrap();
        let repo = crate::sqlite::Repository::with_model_router(
            pool,
            tmp.path().into(),
            http_test_router(&endpoint),
        );
        let service = crate::sqlite::SqliteSpindleService::new(repo);
        let project = service
            .create_project(CreateProjectInput {
                name: "Continuation usage".into(),
                genre: "fantasy".into(),
                project_type: "novel".into(),
                reader_contract: ReaderContract {
                    promise: "A tense escape.".into(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap();
        let prompt = "Draft a scene in which Mara escapes.";
        let first = service
            .test_agent(TestAgentInput {
                agent_id: "test-agent".into(),
                route: Some("draft".into()),
                rating: Some("general".into()),
                test_prompt: Some(prompt.into()),
                project_id: Some(project.project_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let second = service
            .continue_generation(ContinueGenerationInput {
                route: "draft".into(),
                rating: Some("general".into()),
                original_prompt: prompt.into(),
                prior_output: first.output,
                parent_generation_id: first.generation_id,
                project_id: Some(project.project_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(second.truncated);
        assert_eq!(second.output, "latch twice.");

        // This is exactly the prefix the harness obtains by stitching the
        // first two responses. The provider sees the corrected word boundary.
        let stitched = "She checked the latch twice.";
        let final_response = service
            .continue_generation(ContinueGenerationInput {
                route: "draft".into(),
                rating: Some("general".into()),
                original_prompt: prompt.into(),
                prior_output: stitched.into(),
                parent_generation_id: second.generation_id,
                project_id: Some(project.project_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!final_response.truncated);
        assert_eq!(server.join().unwrap(), 3);

        let full_text = format!("{stitched}{}", final_response.output);
        let scene = service
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: full_text.clone(),
                summary: "Mara checks the latch and leaves.".into(),
                content_rating: ContentRating::General,
                generation_id: final_response.generation_id,
                ..Default::default()
            })
            .await
            .unwrap();
        let stored = service
            .repository()
            .get_scene(&scene.scene_id)
            .await
            .unwrap();
        assert_eq!(stored.full_text, full_text);
        let usage = service
            .get_model_usage(GetModelUsageInput {
                project_id: Some(project.project_id),
                scene_id: Some(scene.scene_id),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            usage.total_calls, 3,
            "all three calls generated the saved scene"
        );
        assert_eq!(usage.known_input_tokens, 60);
    }

    #[tokio::test]
    async fn continuation_rejects_missing_explicit_parent_without_dispatch() {
        use spindle_core::models::{ContinueGenerationInput, GetModelUsageInput};

        // If the optional parent is ignored, the provider returns a perfectly
        // usable response and telemetry proves the unexpected dispatch.
        let (endpoint, requests, _server) = spawn_http_capture_server(vec![(
            200,
            serde_json::json!({
                "choices": [{"message": {"content": " and left."}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 15, "completion_tokens": 7}
            })
            .to_string(),
        )]);
        let tmp = tempfile::tempdir().unwrap();
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("missing_parent.db"))
            .await
            .unwrap();
        let service =
            crate::sqlite::SqliteSpindleService::new(crate::sqlite::Repository::with_model_router(
                pool,
                tmp.path().into(),
                http_test_router(&endpoint),
            ));
        let input: ContinueGenerationInput = serde_json::from_value(serde_json::json!({
            "route": "draft",
            "rating": "general",
            "original_prompt": "Draft the scene.",
            "prior_output": "She closed the door",
            "parent_generation_id": "model_generation:unknown"
        }))
        .unwrap();
        let outcome = service.continue_generation(input).await;
        let usage = service
            .get_model_usage(GetModelUsageInput::default())
            .await
            .unwrap();
        assert_eq!(
            (
                outcome.is_err(),
                requests.lock().unwrap().len(),
                usage.total_calls
            ),
            (true, 0, 0),
            "an explicit missing parent cannot fall back to an unrelated generation"
        );
    }
}
