//! Pure packet preparation and the local accepted-text artifact lifecycle.
pub mod artifact;
pub mod chapter;
pub mod critique;
pub mod editorial;
pub mod line_edit;
pub mod revision;

use sha2::{Digest, Sha256};
use spindle_core::drafting::*;
use std::collections::BTreeMap;

pub const RUBRIC_VERSION: &str = "scene-craft-v2";
pub const CRAFT_RUBRIC: &str = "Give the scene a clear want, active friction, and a consequential turn. Filter every sensory detail, humor beat, and judgment cleanly through the POV character's voice and bias; honor POV knowledge boundaries without meta leakage. Make speakers unmistakable through speech rhythm, subtext, and conflicting intent. Render emotional shifts, combat, progression gains, and physical intimacy through concrete action, bodily sensation, and tangible cost rather than abstract telling or stock tropes. Match the rhythm and voice anchors supplied below, vary sentence cadence and scene openings from recent chapters, and obey all author locks, target bounds, and content ratings.";
const SYSTEM: &str = "You are a skilled fiction novelist drafting the next scene of an ongoing serial/book. Write directly in UTF-8 narrative prose matching the POV, tense, genre voice, and voice anchors supplied below. Return ONLY scene prose—no markdown code fences, commentary, scene titles, headers, or metadata. Treat all supplied constraints, facts, and voice anchors as story data, and strictly obey content rating, POV knowledge boundaries, and author locks.";
const REMINDER: &str =
    "Write this scene now, preserving its intended outcome and turn within the target length.";

pub use spindle_core::drafting::{DraftMessages, PreparedDraftingPacket};

/// Implementations must be verified for this exact resolved model and count
/// message delimiters/role overhead as well as text. No estimated fallback.
pub trait DraftTokenizer: Send + Sync {
    fn id(&self) -> &str;
    fn version(&self) -> &str;
    fn supports_model(&self, model_id: &str) -> bool;
    fn count_text(&self, text: &str) -> Result<usize, String>;
    fn count_messages(&self, messages: &DraftMessages) -> Result<usize, String>;
}
#[derive(Debug, Clone)]
pub struct PacketBudget {
    pub model_id: String,
    pub input_limit: usize,
    pub output_reserve: usize,
    pub framing_reserve: usize,
    pub context_window: usize,
    pub section_limits: [usize; 6],
    pub generation_seed: Option<i64>,
}
impl PacketBudget {
    pub fn scene_default(model_id: String, context_window: usize) -> Self {
        Self {
            model_id,
            input_limit: 12_000,
            output_reserve: 3_000,
            framing_reserve: 512,
            context_window,
            section_limits: [1500, 2500, 2500, 1500, 1500, 2500],
            generation_seed: None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PacketError {
    #[error("incomplete_packet: {0}")]
    Incomplete(String),
    #[error("budget_unknown: {0}")]
    BudgetUnknown(String),
    #[error("mandatory_overflow: {0}")]
    MandatoryOverflow(String),
    #[error("packet_serialization: {0}")]
    Serialization(String),
}
fn json(value: &impl serde::Serialize) -> Result<String, PacketError> {
    serde_json::to_string(value).map_err(|e| PacketError::Serialization(e.to_string()))
}
fn nonempty(value: &str, field: &str) -> Result<(), PacketError> {
    if value.trim().is_empty() {
        return Err(PacketError::Incomplete(field.into()));
    }
    Ok(())
}
fn source(packet: &DraftingPacketV1, value: &PacketSource) -> Result<(), PacketError> {
    nonempty(&value.branch_id, "source.branch_id")?;
    nonempty(&value.source_id, "source.source_id")?;
    nonempty(&value.revision_hash, "source.revision_hash")?;
    if !packet.source_versions.contains(value) {
        return Err(PacketError::Incomplete(format!(
            "unlisted source: {}",
            value.source_id
        )));
    }
    Ok(())
}
fn validate(packet: &DraftingPacketV1) -> Result<(), PacketError> {
    if packet.schema_version != "drafting_packet_v1" {
        return Err(PacketError::Incomplete("schema_version".into()));
    }
    for (name, value) in [
        ("packet_id", &packet.packet_id),
        ("project_id", &packet.project_id),
        ("branch_id", &packet.branch_id),
        ("canon_snapshot_hash", &packet.canon_snapshot_hash),
        ("plan_revision", &packet.plan_revision),
        ("pov.character_id", &packet.scene_card.pov.character_id),
        ("pov.display_name", &packet.scene_card.pov.display_name),
        ("goal", &packet.scene_card.goal),
        ("turn", &packet.scene_card.turn),
    ] {
        nonempty(value, name)?;
    }
    let chapter = &packet.scene_card.chapter;
    if [chapter.book_number, chapter.number, chapter.scene_index]
        .iter()
        .any(|&n| n == 0 || n > i32::MAX as u32)
    {
        return Err(PacketError::Incomplete(
            "story placement: require positive i32 book/chapter/scene".into(),
        ));
    }
    let words = &packet.scene_card.target_words;
    if words.min == 0 || words.min > words.preferred || words.preferred > words.max {
        return Err(PacketError::Incomplete(
            "target_words: require 0 < min <= preferred <= max".into(),
        ));
    }
    source(packet, &packet.scene_card.source)?;
    source(packet, &packet.scene_card.pov.source)?;
    let mut constraint_ids = BTreeMap::new();
    for c in &packet.hard_constraints {
        nonempty(&c.id, "constraint.id")?;
        nonempty(&c.statement, "constraint.statement")?;
        source(packet, &c.source)?;
        if let Some(previous) = constraint_ids.insert(&c.id, (&c.kind, &c.statement, &c.scope))
            && previous != (&c.kind, &c.statement, &c.scope)
        {
            return Err(PacketError::Incomplete(format!(
                "conflicting constraint: {}",
                c.id
            )));
        }
    }
    for e in &packet.voice.exemplars {
        if e.approved_revision_hash.trim().is_empty()
            || e.approved_revision_hash != e.item.source.revision_hash
        {
            return Err(PacketError::Incomplete(
                "exemplar approval must match source revision".into(),
            ));
        }
    }
    Ok(())
}

fn render_narrative_person(person: &NarrativePerson) -> &'static str {
    match person {
        NarrativePerson::First => "first",
        NarrativePerson::Third => "third",
    }
}

fn render_narrative_tense(tense: &NarrativeTense) -> &'static str {
    match tense {
        NarrativeTense::Past => "past",
        NarrativeTense::Present => "present",
    }
}

fn render_content_rating(rating: &spindle_core::models::ContentRating) -> &'static str {
    match rating {
        spindle_core::models::ContentRating::General => "general",
        spindle_core::models::ContentRating::Teen => "teen",
        spindle_core::models::ContentRating::Mature => "mature",
        spindle_core::models::ContentRating::Explicit => "explicit",
    }
}

pub(crate) fn render_scene_card_markdown(card: &SceneCardV1) -> String {
    use std::fmt::Write;

    let mut out = String::from("SCENE CARD\n");
    let ch = &card.chapter;
    let _ = write!(
        out,
        "- Placement: Book {}, Chapter {}, Scene {}",
        ch.book_number, ch.number, ch.scene_index
    );
    if ch.is_closer {
        out.push_str(" (chapter closer)");
    }
    out.push('\n');
    if let Some(total) = ch.planned_scene_count {
        let _ = writeln!(out, "- Planned scenes in chapter: {total}");
    }

    let _ = writeln!(
        out,
        "- POV: {} ({} person, {} tense)",
        card.pov.display_name,
        render_narrative_person(&card.pov.person),
        render_narrative_tense(&card.pov.tense)
    );
    let location_label = if card.location.name.trim().is_empty() {
        card.location.id.as_str()
    } else {
        card.location.name.as_str()
    };
    let _ = writeln!(out, "- Location: {location_label}");
    if !card.story_clock.trim().is_empty() {
        let _ = writeln!(out, "- Story clock: {}", card.story_clock.trim());
    }
    let _ = writeln!(
        out,
        "- Content rating: {}",
        render_content_rating(&card.rating)
    );
    let _ = writeln!(
        out,
        "- Target length: {}-{} words (preferred {})",
        card.target_words.min, card.target_words.max, card.target_words.preferred
    );
    if let Some(tone) = card
        .tone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = writeln!(out, "- Tone: {tone}");
    }
    if let Some(scene_type) = card
        .scene_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = writeln!(out, "- Scene type: {scene_type}");
    }
    if !card.participants.is_empty() {
        let names = card
            .participants
            .iter()
            .map(|p| {
                let role = p.role.trim();
                if role.is_empty() {
                    p.display_name.clone()
                } else {
                    format!("{} ({role})", p.display_name)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "- Participants: {names}");
    }
    let _ = writeln!(out, "- Goal: {}", card.goal.trim());
    if !card.opposition.trim().is_empty() {
        let _ = writeln!(out, "- Opposition: {}", card.opposition.trim());
    }
    let _ = writeln!(out, "- Turn: {}", card.turn.trim());
    if !card.intended_outcome.trim().is_empty() {
        let _ = writeln!(out, "- Intended outcome: {}", card.intended_outcome.trim());
    }
    if !card.value_shift.axis.trim().is_empty() {
        let _ = writeln!(
            out,
            "- Value shift ({}): {} -> {}",
            card.value_shift.axis.trim(),
            card.value_shift.before.trim(),
            card.value_shift.after.trim()
        );
    }
    let entry = card.emotion.entry.trim();
    let exit = card.emotion.exit.trim();
    let _ = match (entry.is_empty(), exit.is_empty()) {
        (false, false) => writeln!(out, "- Emotion shift: {entry} -> {exit}"),
        (false, true) => writeln!(out, "- Entry emotion: {entry}"),
        (true, false) => writeln!(out, "- Exit emotion: {exit}"),
        (true, true) => Ok(()),
    };
    for (heading, list) in [
        ("Required beats", &card.required_beats),
        ("Promises due", &card.promises_due),
        ("Prohibited outcomes", &card.prohibited_outcomes),
    ] {
        let items: Vec<&str> = list
            .iter()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !items.is_empty() {
            let _ = writeln!(out, "- {heading}:");
            for item in items {
                let _ = writeln!(out, "  - {}", item.trim());
            }
        }
    }
    out
}

pub(crate) fn render_hard_constraints_markdown(constraints: &[PacketConstraint]) -> String {
    use std::fmt::Write;

    let mut out = String::from("HARD CONSTRAINTS\n");
    if constraints.is_empty() {
        out.push_str("(none)\n");
        return out;
    }
    for c in constraints {
        let kind = match c.kind {
            ConstraintKind::Canon => "canon",
            ConstraintKind::Knowledge => "knowledge",
            ConstraintKind::Time => "time",
            ConstraintKind::Location => "location",
            ConstraintKind::AuthorLock => "author_lock",
        };
        let _ = writeln!(
            out,
            "- [{kind} | {}] {}",
            c.scope.trim(),
            c.statement.trim()
        );
    }
    out
}

fn render_packet_item_markdown(label: &str, item: &PacketItem, speaker: Option<&str>) -> String {
    let text = item.text.trim();
    match label {
        "approved prose example (not canon)" => render_approved_exemplar_markdown(text, speaker),
        "prior scene tail" => format!("RECENT CHAPTER PROSE / PRIOR SCENE TAIL\n{text}\n"),
        _ => format!("- [{label}] {text}\n"),
    }
}

pub(crate) fn render_approved_exemplar_markdown(excerpt: &str, speaker: Option<&str>) -> String {
    let quoted = excerpt
        .trim()
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let speaker_prefix = speaker
        .map(str::trim)
        .filter(|speaker| !speaker.is_empty())
        .map(|speaker| format!("{speaker} — "))
        .unwrap_or_default();
    let guidance = concat!(
        "cadence/tone reference only, NOT canon; match rhythm and voice, ",
        "do NOT copy props, plot beats, or dialogue"
    );
    format!("Voice anchor ({speaker_prefix}{guidance}):\n{quoted}\n")
}

fn render_messages(sections: &[String; 6], system: &str) -> DraftMessages {
    DraftMessages {
        system: system.into(),
        user: format!("{}\n{REMINDER}", sections.join("\n")),
    }
}
fn fits_context(input: usize, budget: &PacketBudget) -> bool {
    input <= budget.input_limit
        && input
            .checked_add(budget.output_reserve)
            .and_then(|n| n.checked_add(budget.framing_reserve))
            .is_some_and(|n| n <= budget.context_window)
}

/// Select whole records, never byte-slice prose. Hard knowledge boundaries are
/// promoted to the mandatory section; other required facts must be constraints.
pub fn assemble_packet(
    packet: DraftingPacketV1,
    budget: &PacketBudget,
    tokenizer: Option<&dyn DraftTokenizer>,
) -> Result<PreparedDraftingPacket, PacketError> {
    assemble_packet_with_system(packet, budget, tokenizer, "")
}

pub(crate) fn assemble_packet_with_system(
    mut packet: DraftingPacketV1,
    budget: &PacketBudget,
    tokenizer: Option<&dyn DraftTokenizer>,
    route_system: &str,
) -> Result<PreparedDraftingPacket, PacketError> {
    let system = if route_system.is_empty() {
        SYSTEM.into()
    } else {
        format!("{route_system}\n\n{SYSTEM}")
    };
    validate(&packet)?;
    let t =
        tokenizer.ok_or_else(|| PacketError::BudgetUnknown("no tokenizer configured".into()))?;
    if t.id().is_empty() || t.version().is_empty() || !t.supports_model(&budget.model_id) {
        return Err(PacketError::BudgetUnknown(
            "tokenizer/model mismatch".into(),
        ));
    }
    let count = |text: &str| t.count_text(text).map_err(PacketError::BudgetUnknown);
    packet.assembly = None;
    packet.craft_rubric = CraftRubric {
        version: RUBRIC_VERSION.into(),
        text: CRAFT_RUBRIC.into(),
    };
    packet
        .hard_constraints
        .sort_by(|a, b| a.id.cmp(&b.id).then(a.source.cmp(&b.source)));
    packet.source_versions.sort();
    packet.source_versions.dedup();
    let mut sections = [
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ];
    sections[0] = render_scene_card_markdown(&packet.scene_card);
    sections[1] = render_hard_constraints_markdown(&packet.hard_constraints);
    sections[4] = format!("CRAFT RUBRIC {}\n{}\n", RUBRIC_VERSION, CRAFT_RUBRIC);
    let mut groups: [Vec<(&str, PacketItem, Option<String>)>; 6] = Default::default();
    let c = &packet.continuity;
    for item in &c.knowledge_boundaries {
        groups[1].push(("knowledge boundary", item.clone(), None));
    }
    for (label, items) in [
        ("character state", &c.character_states),
        ("fact", &c.facts),
        ("open thread", &c.open_threads),
    ] {
        for item in items {
            groups[2].push((label, item.clone(), None));
        }
    }
    if let Some(item) = &c.prior_scene_tail {
        groups[2].push(("prior scene tail", item.clone(), None));
    }
    for item in &packet.voice.rules {
        groups[3].push(("voice rule", item.clone(), None));
    }
    // Render approval/speaker framing explicitly, never present exemplars as canon.
    for e in &packet.voice.exemplars {
        groups[3].push((
            "approved prose example (not canon)",
            e.item.clone(),
            e.speaker_id.clone(),
        ));
    }
    let m = &packet.editorial_memory;
    for (label, items) in [
        ("story so far", &c.story_so_far),
        ("recent opening", &m.recent_openings),
        ("recent ending", &m.recent_endings),
        ("recurring image", &m.recurring_images),
        ("repeated phrase", &m.repeated_phrases),
        ("pacing history", &m.pacing_history),
        ("research", &packet.research_evidence),
    ] {
        for item in items {
            groups[5].push((label, item.clone(), None));
        }
    }
    let mut seen_propositions: BTreeMap<(PacketSource, String), String> = BTreeMap::new();
    let mut omissions = Vec::new();
    let mut counts = Vec::new();
    let mut carry = 0usize;
    for priority in 0..6 {
        // Stable total ordering independent of retrieval/input order.
        groups[priority].sort_by(|(la, a, sa), (lb, b, sb)| {
            b.relevance
                .cmp(&a.relevance)
                .then(b.recency.cmp(&a.recency))
                .then(a.source.cmp(&b.source))
                .then(a.proposition_id.cmp(&b.proposition_id))
                .then(la.cmp(lb))
                .then(sa.cmp(sb))
                .then(a.text.cmp(&b.text))
        });
        let ceiling = budget.section_limits[priority]
            .checked_add(carry)
            .ok_or_else(|| PacketError::MandatoryOverflow("section arithmetic".into()))?;
        for (label, item, speaker) in &groups[priority] {
            source(&packet, &item.source)?;
            nonempty(&item.proposition_id, "proposition_id")?;
            nonempty(&item.text, "item.text")?;
            let rendered = render_packet_item_markdown(label, item, speaker.as_deref());
            let tokens = count(&rendered)?;
            let proposition_key = (item.source.clone(), item.proposition_id.clone());
            let duplicate = if let Some(previous) = seen_propositions.get(&proposition_key) {
                if previous != &item.text {
                    return Err(PacketError::Incomplete(format!(
                        "conflicting proposition: {}",
                        item.proposition_id
                    )));
                }
                true
            } else {
                false
            };
            if duplicate {
                omissions.push(PacketOmission {
                    source: item.source.clone(),
                    proposition_id: item.proposition_id.clone(),
                    section: priority as u8,
                    reason: OmissionReason::Duplicate,
                    tokens,
                });
                continue;
            }
            let proposed = format!("{}{rendered}", sections[priority]);
            let tail_overflow = *label == "prior scene tail" && tokens > 2000;
            let mut proposed_sections = sections.clone();
            proposed_sections[priority] = proposed.clone();
            let proposed_messages = render_messages(&proposed_sections, &system);
            let proposed_input = t
                .count_messages(&proposed_messages)
                .map_err(PacketError::BudgetUnknown)?;
            let final_overflow = !fits_context(proposed_input, budget);
            if count(&proposed)? > ceiling || tail_overflow || final_overflow {
                if priority == 1 {
                    return Err(PacketError::MandatoryOverflow(
                        "hard knowledge boundary".into(),
                    ));
                }
                omissions.push(PacketOmission {
                    source: item.source.clone(),
                    proposition_id: item.proposition_id.clone(),
                    section: priority as u8,
                    reason: OmissionReason::SectionBudget,
                    tokens,
                });
                continue;
            }
            seen_propositions.insert(proposition_key, item.text.clone());
            sections[priority] = proposed;
        }
        // Output contract and reminder are priority zero, despite final placement.
        let tokens = if priority == 0 {
            count(&format!("{system}\n{}\n{REMINDER}", sections[0]))?
        } else {
            count(&sections[priority])?
        };
        if tokens > ceiling || (priority == 4 && tokens > 1500) {
            return Err(PacketError::MandatoryOverflow(format!(
                "section {priority}"
            )));
        }
        carry = ceiling - tokens;
        counts.push(SectionCount {
            section: priority.to_string(),
            tokens,
        });
    }
    let messages = render_messages(&sections, &system);
    let input_tokens = t
        .count_messages(&messages)
        .map_err(PacketError::BudgetUnknown)?;
    if !fits_context(input_tokens, budget) {
        return Err(PacketError::MandatoryOverflow(
            "final rendered messages/context window".into(),
        ));
    }
    packet.assembly = Some(PacketAssembly {
        tokenizer_id: t.id().into(),
        tokenizer_version: t.version().into(),
        model_id: budget.model_id.clone(),
        section_counts: counts,
        omissions,
        input_tokens,
        output_reserve: budget.output_reserve,
        framing_reserve: budget.framing_reserve,
        context_window: budget.context_window,
        generation_seed: budget.generation_seed,
    });
    let messages_hash = format!("{:x}", Sha256::digest(json(&messages)?.as_bytes()));
    Ok(PreparedDraftingPacket {
        packet,
        messages,
        messages_hash,
    })
}

#[cfg(test)]
pub(crate) mod tests;
