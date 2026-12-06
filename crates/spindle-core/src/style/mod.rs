//! Project-level **style contract**: the single source of truth for genre-voice
//! enforcement.
//!
//! Spindle previously presented the reader contract as context but never
//! enforced it. The writing pipeline was built around literary-fiction craft
//! techniques, so a comedy webnovel could silently come out as a contemplative
//! grief memoir. This module centralizes "what should the prose FEEL like" so
//! that scene-context assembly, the `save_scene_draft` gate, the
//! `style_compliance` validator, and the dual-persona review's Target Reader
//! persona all read the *same* contract instead of re-deriving it (or ignoring
//! it) independently.
//!
//! A [`StyleDirective`] is assembled from three sources:
//! 1. the project [`reader_contract`](crate::models::ReaderContract)
//!    (`promise`, `style_notes`, `boundaries`),
//! 2. world rules whose `rule_type` is `"style"`, and
//! 3. the project [`NarratorVoice`] (prose-level narration directive).
//!
//! The deterministic [`StyleDirective::scan`] only catches *coarse* signals
//! (a grief-beat tone string on a comedy project, a contemplative no-hook
//! chapter ending). Reliable genre judgement ("is this actually funny?") is
//! semantic and belongs to the LLM-backed review persona — this scanner is the
//! cheap, always-on first line, not the whole defense.

pub mod antislop;
pub mod profile;
pub mod scanner;

pub use profile::*;
pub use scanner::{StyleDriftHit, StyleDriftSeverity, StyleScanInput};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Prose-level narration directive. For first-person or close-third narration
/// the narrator's voice *is* the prose style of the whole book, which a
/// per-character dialogue voice profile cannot capture. All fields are optional
/// so a project can specify only what it cares about.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct NarratorVoice {
    /// How often the reader should laugh / how dense the comedy is
    /// (e.g. "high — a laugh a page", "light wry undertone", "none").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comedy_density: Option<String>,
    /// Punchy/snappy vs contemplative/flowing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pacing_feel: Option<String>,
    /// Balance of interior monologue vs dialogue/action
    /// (e.g. "dialogue-forward", "heavy interiority").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interiority_ratio: Option<String>,
    /// Default emotional register
    /// (e.g. "funny-and-sarcastic", "brooding-and-reflective").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emotional_register: Option<String>,
    /// Preferred chapter-ending beat
    /// (e.g. "hook", "cliffhanger", "laugh", "grief beat", "resolution").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_ending_style: Option<String>,
    /// Freeform extra narration directives.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl NarratorVoice {
    /// True when no narration directive has been set.
    pub fn is_empty(&self) -> bool {
        self.comedy_density.is_none()
            && self.pacing_feel.is_none()
            && self.interiority_ratio.is_none()
            && self.emotional_register.is_none()
            && self.chapter_ending_style.is_none()
            && self.notes.is_empty()
    }

    fn render_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(value) = field_value(&self.emotional_register) {
            lines.push(format!("  - Emotional register: {value}"));
        }
        if let Some(value) = field_value(&self.comedy_density) {
            lines.push(format!("  - Comedy density: {value}"));
        }
        if let Some(value) = field_value(&self.pacing_feel) {
            lines.push(format!("  - Pacing feel: {value}"));
        }
        if let Some(value) = field_value(&self.interiority_ratio) {
            lines.push(format!("  - Interiority vs dialogue: {value}"));
        }
        if let Some(value) = field_value(&self.chapter_ending_style) {
            lines.push(format!("  - Chapter-ending style: {value}"));
        }
        for note in &self.notes {
            let note = note.trim();
            if !note.is_empty() {
                lines.push(format!("  - {note}"));
            }
        }
        lines
    }
}

/// A world rule of type `style`, surfaced as a mandatory prose-level directive
/// rather than background lore.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct StyleRule {
    pub rule_name: String,
    pub description: String,
}

/// The consolidated style contract for a project. This is what the scene
/// pipeline reads to enforce genre voice. Built via
/// [`StyleDirective::assemble`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct StyleDirective {
    pub genre: String,
    pub project_type: String,
    pub promise: String,
    #[serde(default)]
    pub style_notes: Vec<String>,
    #[serde(default)]
    pub boundaries: Vec<String>,
    #[serde(default)]
    pub style_rules: Vec<StyleRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrator_voice: Option<NarratorVoice>,
}

/// Genre intent flags derived from the directive's free-text fields. Heuristic,
/// case-insensitive keyword matching — deliberately conservative so that the
/// deterministic scanner does not cry wolf.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StyleIntent {
    /// The genre demands humor (comedy, rom-com, satire, "raunchy", ...).
    pub wants_comedy: bool,
    /// The creative contract asks for fast pacing, rather than merely naming
    /// a publishing format or genre.
    pub wants_fast_pacing: bool,
    /// Chapters should end on hooks/cliffhangers rather than resolution beats.
    pub wants_hook_endings: bool,
    /// Explicit contract language declines cliffhangers / hook endings.
    pub declines_hooks: bool,
    /// Progression / cultivation / power-climb payoff expected.
    pub wants_progression: bool,
    /// LitRPG / GameLit system integration expected.
    pub wants_litrpg: bool,
    /// Sci-fi operational constraint and tech grounding expected.
    pub wants_scifi: bool,
    /// Explicit NSFW chemistry expected (unless explicitly declined).
    pub wants_explicit_nsfw: bool,
    /// Episodic webseries / serial delivery cadence.
    pub is_webseries: bool,
    /// The project explicitly embraces literary/contemplative prose — when set,
    /// literary-marker heuristics are suppressed (they would be false positives).
    pub is_literary: bool,
}

fn is_negated_before(haystack: &str, match_pos: usize) -> bool {
    let prefix = &haystack[..match_pos];
    let clause_start = prefix
        .rfind(['\n', '.', ';', ',', ':', '(', '[', '!'])
        .map_or(0, |idx| idx + 1);
    let clause = prefix[clause_start..].trim_end();
    if clause.is_empty() {
        return false;
    }
    if ["anti-", "non-", "no-", "zero-", "never-"]
        .iter()
        .any(|prefix| clause.ends_with(prefix))
    {
        return true;
    }
    clause
        .split_whitespace()
        .rev()
        .take(5)
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-'))
        .any(|word| {
            matches!(
                word,
                "no" | "zero"
                    | "never"
                    | "not"
                    | "without"
                    | "avoid"
                    | "avoiding"
                    | "refuse"
                    | "refusing"
                    | "don't"
                    | "dont"
                    | "doesn't"
                    | "won't"
                    | "anti"
            )
        })
}

fn contains_unnegated(haystack: &str, needle: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = haystack[offset..].find(needle) {
        let abs = offset + rel;
        if !is_negated_before(haystack, abs) {
            return true;
        }
        offset = abs + needle.len();
    }
    false
}

fn is_qualified_tonal_humor(haystack: &str, match_pos: usize) -> bool {
    let prefix = &haystack[..match_pos];
    let clause_start = prefix
        .rfind(['\n', '.', ';', ',', ':', '(', '[', '!'])
        .map_or(0, |idx| idx + 1);
    let clause = prefix[clause_start..].trim_end();
    if clause.is_empty() {
        return false;
    }
    clause
        .split_whitespace()
        .rev()
        .take(3)
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-'))
        .any(|word| {
            matches!(
                word,
                "dark"
                    | "dry"
                    | "sardonic"
                    | "gallows"
                    | "deadpan"
                    | "wry"
                    | "bitter"
                    | "bleak"
                    | "black"
                    | "grim"
                    | "subtle"
                    | "occasional"
                    | "undertone"
                    | "touch"
                    | "hint"
                    | "flash"
                    | "undercurrent"
                    | "no"
                    | "without"
                    | "not"
                    | "zero"
            )
        })
}

fn contains_primary_comedy_humor(haystack: &str) -> bool {
    ["humor", "humour"].iter().any(|needle| {
        let mut offset = 0usize;
        while let Some(rel) = haystack[offset..].find(needle) {
            let abs = offset + rel;
            if !is_qualified_tonal_humor(haystack, abs) {
                return true;
            }
            offset = abs + needle.len();
        }
        false
    })
}

impl StyleDirective {
    /// Assemble a directive from its three sources. `narrator_voice` is dropped
    /// if empty so callers can treat `None`/empty uniformly.
    pub fn assemble(
        genre: impl Into<String>,
        project_type: impl Into<String>,
        promise: impl Into<String>,
        style_notes: Vec<String>,
        boundaries: Vec<String>,
        style_rules: Vec<StyleRule>,
        narrator_voice: Option<NarratorVoice>,
    ) -> Self {
        let narrator_voice = narrator_voice.filter(|voice| !voice.is_empty());
        Self {
            genre: genre.into(),
            project_type: project_type.into(),
            promise: promise.into(),
            style_notes,
            boundaries,
            style_rules,
            narrator_voice,
        }
    }

    /// True when there is no style signal at all worth enforcing or rendering.
    pub fn is_empty(&self) -> bool {
        self.genre.trim().is_empty()
            && self.project_type.trim().is_empty()
            && self.promise.trim().is_empty()
            && self.style_notes.iter().all(|note| note.trim().is_empty())
            && self.boundaries.iter().all(|note| note.trim().is_empty())
            && self.style_rules.is_empty()
            && self.narrator_voice.is_none()
    }

    /// Lowercased haystack of every free-text field, used for intent detection.
    fn intent_haystack(&self) -> String {
        let mut parts: Vec<String> = vec![
            self.genre.clone(),
            self.project_type.clone(),
            self.promise.clone(),
        ];
        parts.extend(self.style_notes.iter().cloned());
        parts.extend(self.boundaries.iter().cloned());
        for rule in &self.style_rules {
            parts.push(rule.rule_name.clone());
            parts.push(rule.description.clone());
        }
        if let Some(voice) = &self.narrator_voice {
            parts.extend(
                [
                    &voice.comedy_density,
                    &voice.pacing_feel,
                    &voice.interiority_ratio,
                    &voice.emotional_register,
                    &voice.chapter_ending_style,
                ]
                .into_iter()
                .flatten()
                .cloned(),
            );
            parts.extend(voice.notes.iter().cloned());
        }
        parts.join("\n").to_lowercase()
    }

    /// Derive the [`StyleIntent`] flags from the directive's text.
    pub fn intent(&self) -> StyleIntent {
        let haystack = self.intent_haystack();
        let has_any = |needles: &[&str]| needles.iter().any(|needle| haystack.contains(needle));

        let wants_comedy = has_any(&[
            "comedy",
            "comedic",
            "funny",
            "raunchy",
            "laugh",
            "satire",
            "farce",
            "rom-com",
            "romcom",
            "slapstick",
            "hilar",
            "absurd",
        ]) || contains_primary_comedy_humor(&haystack);
        let wants_fast_pacing = has_any(&[
            "punchy",
            "snappy",
            "fast pac",
            "page-turner",
            "pageturner",
            "fast-pac",
        ]);
        let ending = self
            .narrator_voice
            .as_ref()
            .and_then(|voice| voice.chapter_ending_style.as_deref())
            .unwrap_or("")
            .to_lowercase();
        // Distribution format and fast pacing do not require cliffhangers.
        // Explicit ending direction takes precedence over broad style language.
        let ending_text = if ending.is_empty() {
            &haystack
        } else {
            &ending
        };
        let declines_hooks = [
            "no cliffhang",
            "without cliffhang",
            "avoid cliffhang",
            "no hook",
            "without hook",
            "not every",
            "quiet",
            "reflective",
            "resolution",
        ]
        .iter()
        .any(|phrase| ending_text.contains(phrase));
        let wants_hook_endings = !declines_hooks
            && ["hook", "cliffhang"]
                .iter()
                .any(|phrase| ending_text.contains(phrase));

        let wants_progression = has_any(&[
            "progression",
            "cultivation",
            "leveling",
            "power fantasy",
            "power-fantasy",
            "ascension",
            "rank up",
            "rank-up",
            "advancement",
            "breakthrough",
            "zero to hero",
        ]);
        let wants_litrpg = has_any(&[
            "litrpg",
            "lit-rpg",
            "gamelit",
            "game-lit",
            "stat sheet",
            "status window",
            "skill tree",
            "gacha",
            "system apocalypse",
            "dungeon core",
            "level-up",
            "level up",
        ]);
        let wants_scifi = has_any(&[
            "sci-fi",
            "scifi",
            "science fiction",
            "cyberpunk",
            "space opera",
            "hard sf",
            "mecha",
            "starship",
            "orbital",
            "cybernetic",
            "post-human",
        ]);
        let has_unnegated_any = |needles: &[&str]| {
            needles
                .iter()
                .any(|needle| contains_unnegated(&haystack, needle))
        };
        let declines_explicit = has_unnegated_any(&[
            "fade to black",
            "fade-to-black",
            "closed door",
            "closed-door",
        ]) || has_any(&["clean romance", "no explicit", "no nsfw"]);
        let wants_explicit_nsfw = !declines_explicit
            && has_any(&[
                "nsfw", "erotica", "erotic", "explicit", "smut", "porn", "spice", "spicy", "harem",
                "steamy",
            ]);
        let is_webseries = has_any(&[
            "webnovel",
            "web novel",
            "webseries",
            "web series",
            "webserial",
            "serial",
            "episodic",
            "royal road",
            "patreon",
        ]);

        // Only treat the project as deliberately literary when it says so AND
        // it is not also asking for comedy/fast pacing/genre-pulp payoff (a
        // literary comedy still wants the comedy heuristics to run).
        let is_literary = !wants_comedy
            && !wants_fast_pacing
            && !wants_progression
            && !wants_litrpg
            && !wants_explicit_nsfw
            && has_any(&[
                "literary fiction",
                "literary",
                "prestige",
                "prose poem",
                "contemplative",
                "meditative",
                "elegiac",
                "lyrical",
            ]);

        StyleIntent {
            wants_comedy,
            wants_fast_pacing,
            wants_hook_endings,
            declines_hooks,
            wants_progression,
            wants_litrpg,
            wants_scifi,
            wants_explicit_nsfw,
            is_webseries,
            is_literary,
        }
    }

    /// Derive crisp, one-line Target Reader questions from this contract's intent.
    pub fn target_reader_questions(&self) -> Vec<&'static str> {
        let intent = self.intent();
        let mut questions = Vec::new();
        if intent.wants_progression {
            questions.push(
                "Progression payoff: did the character's climb feel earned through tactical pressure or cost rather than stagnant filler or unearned stat inflation?",
            );
        }
        if intent.wants_litrpg {
            questions.push(
                "LitRPG integration: did system mechanics and stats drive clever choices cleanly without drowning the prose in repetitive status-sheet walls?",
            );
        }
        if intent.wants_scifi {
            questions.push(
                "Sci-fi grounding: did technology, ship/implant limits, and physical constraints create concrete stakes rather than handwaved magic?",
            );
        }
        if intent.wants_explicit_nsfw {
            questions.push(
                "Explicit chemistry: in explicit scenes, did the prose stay grounded in character voice, power dynamics, and relationship consequences without fading to black or turning clinical?",
            );
        }
        if intent.is_webseries && !intent.declines_hooks {
            questions.push(
                "Serial pull: does the chapter ending make me click Next Chapter immediately instead of fizzling into a wrap-up summary?",
            );
        }
        if intent.wants_comedy {
            questions.push(
                "Comedy delivery: did the scene actually land genuine laughs rather than settling for one wry aside?",
            );
        }
        if intent.wants_hook_endings {
            questions.push(
                "Hook ending: does the chapter close on sharp forward momentum instead of a quiet/reflective beat?",
            );
        }
        questions
    }

    /// Render the forceful "Project Style Requirements" block injected at the
    /// top of scene context and into the standards section. Returns `None` when
    /// the directive is empty.
    pub fn render_markdown(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let intent = self.intent();
        let mut lines = vec!["\n## Project Style Requirements".to_string()];

        let descriptor = self.genre_descriptor();
        lines.push(format!(
            "These requirements are MANDATORY and override general craft guidance wherever they \
             conflict. This project is {descriptor}."
        ));

        if !self.promise.trim().is_empty() {
            lines.push(format!(
                "\n- **Promise to the reader**: {}",
                self.promise.trim()
            ));
        }

        let style_notes: Vec<&str> = self
            .style_notes
            .iter()
            .map(|note| note.trim())
            .filter(|note| !note.is_empty())
            .collect();
        if !style_notes.is_empty() {
            lines.push("\n**Style notes (the prose MUST deliver these):**".to_string());
            for note in style_notes {
                lines.push(format!("- {note}"));
            }
        }

        let boundaries: Vec<&str> = self
            .boundaries
            .iter()
            .map(|note| note.trim())
            .filter(|note| !note.is_empty())
            .collect();
        if !boundaries.is_empty() {
            lines.push("\n**Boundaries (keep these OUT):**".to_string());
            for note in boundaries {
                lines.push(format!("- {note}"));
            }
        }

        if !self.style_rules.is_empty() {
            lines.push("\n**Style directives (mandatory prose-level world rules):**".to_string());
            for rule in &self.style_rules {
                lines.push(format!(
                    "- [STYLE DIRECTIVE] **{}**: {}",
                    rule.rule_name.trim(),
                    rule.description.trim()
                ));
            }
        }

        if let Some(voice) = &self.narrator_voice {
            let voice_lines = voice.render_lines();
            if !voice_lines.is_empty() {
                lines.push(
                    "\n**Narrator voice (this IS the prose style — write the narration to it):**"
                        .to_string(),
                );
                lines.extend(voice_lines);
            }
        }

        // The closing imperative — phrased so a craft-optimizing model cannot
        // rationalize a beautiful but off-genre scene.
        lines.push("\n**Enforcement:** Your prose MUST deliver on the above.".to_string());
        if intent.wants_comedy {
            lines.push(
                "If the scene is not funny, it has failed regardless of how well-crafted it is — \
                 a wry aside is not comedy."
                    .to_string(),
            );
        }
        if intent.wants_hook_endings {
            lines.push(
                "If a chapter-ending scene closes on a quiet/reflective/grief beat instead of a \
                 hook, it has failed regardless of how \"emotionally resonant\" the ending is."
                    .to_string(),
            );
        }
        if intent.wants_fast_pacing {
            lines.push(
                "Keep the pacing punchy and serialized; do not drift into slow literary rhythm."
                    .to_string(),
            );
        }
        if intent.wants_progression
            || intent.wants_litrpg
            || intent.wants_scifi
            || intent.wants_explicit_nsfw
            || (intent.is_webseries && !intent.declines_hooks)
        {
            lines.push("\n**Genre Craft Mandates:**".to_string());
            if intent.wants_progression {
                lines.push(
                    "- Earn every progression gain through tactical choice, pressure, or real cost, and make the before/after capability delta concrete on page."
                        .to_string(),
                );
            }
            if intent.wants_litrpg {
                lines.push(
                    "- Keep LitRPG system alerts crisp and causally tied to active choices; never drown the scene in stacked stat-sheet dumps."
                        .to_string(),
                );
            }
            if intent.wants_scifi {
                lines.push(
                    "- Ground sci-fi tech, implants, and ship systems in sensory feedback and hard operational limits (heat, power, latency, vacuum, biology) as dramatic fuel."
                        .to_string(),
                );
            }
            if intent.wants_explicit_nsfw {
                lines.push(
                    "- Never fade to black or retreat into clinical summaries inside explicit-rated scenes; keep intimacy anchored in character voice, physical specificity, power dynamics, and story consequences."
                        .to_string(),
                );
            }
            if intent.is_webseries && !intent.declines_hooks {
                lines.push(
                    "- Sustain chapter-to-chapter forward pull; avoid deflating sleep-it-off or tomorrow wrap-up endings."
                        .to_string(),
                );
            }
        }
        lines.push(
            "\"Beautifully written\" is never a defense against \"wrong for this book.\""
                .to_string(),
        );

        Some(lines.join("\n"))
    }

    /// A short human descriptor like `an NSFW Comedy Webnovel` for the directive
    /// header, derived from project_type + genre.
    fn genre_descriptor(&self) -> String {
        let project_type = self.project_type.trim();
        let genre = self.genre.trim();
        match (project_type.is_empty(), genre.is_empty()) {
            (false, false) => format!("a {project_type} in the {genre} genre"),
            (false, true) => format!("a {project_type} project"),
            (true, false) => format!("a {genre} project"),
            (true, true) => "a project with a declared style contract".to_string(),
        }
    }

    /// Run the deterministic style-drift heuristics against a draft.
    pub fn scan(&self, input: &StyleScanInput) -> Vec<StyleDriftHit> {
        scanner::scan(self, input)
    }
}

fn field_value(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comedy_directive() -> StyleDirective {
        StyleDirective::assemble(
            "Comedy",
            "NSFW Comedy Webnovel",
            "A raunchy, funny gacha power-fantasy romp",
            vec![
                "Raunchy modern comedy tone".to_string(),
                "Fast-paced webnovel with clear progression".to_string(),
            ],
            vec!["Focus on raunchy comedy and fun over dark themes".to_string()],
            vec![StyleRule {
                rule_name: "Prose Style Bible — Webnovel-First, Comedy-First".to_string(),
                description: "No grief-beat endings; no contemplative literary pacing.".to_string(),
            }],
            Some(NarratorVoice {
                emotional_register: Some("funny-and-sarcastic".to_string()),
                chapter_ending_style: Some("hook".to_string()),
                ..Default::default()
            }),
        )
    }

    #[test]
    fn empty_directive_renders_nothing() {
        let directive = StyleDirective::default();
        assert!(directive.is_empty());
        assert!(directive.render_markdown().is_none());
        assert!(directive.scan(&StyleScanInput::default()).is_empty());
    }

    #[test]
    fn comedy_intent_is_detected() {
        let intent = comedy_directive().intent();
        assert!(intent.wants_comedy);
        assert!(intent.wants_fast_pacing);
        assert!(intent.wants_hook_endings);
        assert!(!intent.is_literary);
    }

    #[test]
    fn serial_format_does_not_override_the_requested_pace_or_ending() {
        let mut directive = StyleDirective::assemble(
            "Fantasy",
            "webserial",
            "Patient character growth",
            vec![],
            vec![],
            vec![],
            None,
        );
        assert!(!directive.intent().wants_fast_pacing);
        assert!(!directive.intent().wants_hook_endings);
        assert!(
            !directive
                .render_markdown()
                .unwrap()
                .contains("quiet/reflective/grief")
        );
        directive.style_notes.push("Punchy pacing".into());
        assert!(directive.intent().wants_fast_pacing);
        assert!(!directive.intent().wants_hook_endings);
        directive.narrator_voice = Some(NarratorVoice {
            chapter_ending_style: Some("Cliffhanger endings".into()),
            ..Default::default()
        });
        assert!(directive.intent().wants_hook_endings);
        directive
            .narrator_voice
            .as_mut()
            .unwrap()
            .chapter_ending_style = Some("Quiet resolution without cliffhangers".into());
        assert!(!directive.intent().wants_hook_endings);
    }

    #[test]
    fn literary_project_is_not_flagged_as_comedy() {
        let directive = StyleDirective::assemble(
            "Literary Fiction",
            "Novel",
            "A contemplative meditation on grief and memory",
            vec!["Lyrical, flowing, contemplative prose".to_string()],
            Vec::new(),
            Vec::new(),
            None,
        );
        let intent = directive.intent();
        assert!(!intent.wants_comedy);
        assert!(intent.is_literary);
    }

    #[test]
    fn render_includes_forceful_enforcement_for_comedy() {
        let rendered = comedy_directive().render_markdown().expect("non-empty");
        assert!(rendered.contains("Project Style Requirements"));
        assert!(rendered.contains("MANDATORY"));
        assert!(rendered.contains("[STYLE DIRECTIVE]"));
        assert!(rendered.contains("not funny, it has failed"));
        assert!(rendered.contains("Narrator voice"));
    }

    #[test]
    fn genre_engines_detect_intents_render_mandates_and_build_reader_lenses() {
        let directive = StyleDirective::assemble(
            "Sci-Fi LitRPG",
            "webseries",
            "Orbital cyberpunk progression fantasy with explicit chemistry and power dynamics.",
            vec!["Crisp status window alerts".to_string()],
            vec![],
            vec![],
            None,
        );
        let intent = directive.intent();
        assert!(intent.wants_progression);
        assert!(intent.wants_litrpg);
        assert!(intent.wants_scifi);
        assert!(intent.wants_explicit_nsfw);
        assert!(intent.is_webseries);
        assert!(!intent.declines_hooks);
        assert!(!intent.is_literary);

        let rendered = directive.render_markdown().expect("rendered");
        assert!(rendered.contains("Genre Craft Mandates"));
        assert!(rendered.contains("Earn every progression gain"));
        assert!(rendered.contains("Keep LitRPG system alerts crisp"));
        assert!(rendered.contains("Ground sci-fi tech, implants, and ship systems"));
        assert!(rendered.contains("Never fade to black"));
        assert!(rendered.contains("Sustain chapter-to-chapter forward pull"));

        let questions = directive.target_reader_questions();
        assert!(
            questions
                .iter()
                .any(|q| q.starts_with("Progression payoff:"))
        );
        assert!(
            questions
                .iter()
                .any(|q| q.starts_with("LitRPG integration:"))
        );
        assert!(questions.iter().any(|q| q.starts_with("Sci-fi grounding:")));
        assert!(
            questions
                .iter()
                .any(|q| q.starts_with("Explicit chemistry:"))
        );
        assert!(questions.iter().any(|q| q.starts_with("Serial pull:")));
    }

    #[test]
    fn fade_to_black_boundary_suppresses_explicit_nsfw_intent() {
        let directive = StyleDirective::assemble(
            "Romance",
            "webnovel",
            "Spicy romance between rival pilots.",
            vec![],
            vec!["Fade-to-black intimacy only".to_string()],
            vec![],
            None,
        );
        let intent = directive.intent();
        assert!(intent.is_webseries);
        assert!(!intent.wants_explicit_nsfw);
        assert!(
            !directive
                .target_reader_questions()
                .iter()
                .any(|q| q.starts_with("Explicit chemistry:"))
        );
    }

    #[test]
    fn negated_fade_to_black_enables_explicit_nsfw_intent() {
        let directive = StyleDirective::assemble(
            "Sci-Fi Progression",
            "webseries",
            "Explicit on-page intimacy with zero fade-to-black.",
            vec![],
            vec!["No fade-to-black during pivotal explicit scenes.".to_string()],
            vec![],
            None,
        );
        let intent = directive.intent();
        assert!(intent.wants_explicit_nsfw);
        let rendered = directive.render_markdown().expect("rendered");
        assert!(rendered.contains("Never fade to black"));
        assert!(
            directive
                .target_reader_questions()
                .iter()
                .any(|q| q.starts_with("Explicit chemistry:"))
        );

        let never_directive = StyleDirective::assemble(
            "Romance",
            "webseries",
            "Spicy romance — never fade to black or closed-door shortcuts.",
            vec![],
            vec![],
            vec![],
            None,
        );
        assert!(never_directive.intent().wants_explicit_nsfw);

        // Sentence and comma boundaries must NOT leak negation into a genuine fade-to-black rule.
        let sentence_split = StyleDirective::assemble(
            "Romance",
            "webseries",
            "Spicy romance.",
            vec!["No cliffhangers. Fade-to-black romance.".to_string()],
            vec![],
            vec![],
            None,
        );
        assert!(!sentence_split.intent().wants_explicit_nsfw);

        let comma_split = StyleDirective::assemble(
            "Romance",
            "webseries",
            "Spicy romance.",
            vec!["No gore, closed-door romance.".to_string()],
            vec![],
            vec![],
            None,
        );
        assert!(!comma_split.intent().wants_explicit_nsfw);

        let mixed = StyleDirective::assemble(
            "Romance",
            "webseries",
            "Spicy romance.",
            vec!["No fade-to-black in combat; fade-to-black in romance.".to_string()],
            vec![],
            vec![],
            None,
        );
        assert!(!mixed.intent().wants_explicit_nsfw);
    }

    #[test]
    fn dark_sardonic_humor_does_not_force_comedy_enforcement() {
        let directive = StyleDirective::assemble(
            "Sci-Fi Progression LitRPG",
            "serial",
            "Orbital salvage thriller with earned explicit stakes.",
            vec![
                "Close third POV with dark sardonic humor under pressure.".to_string(),
                "Keep tactical alerts punchy.".to_string(),
            ],
            vec![],
            vec![],
            None,
        );
        let intent = directive.intent();
        assert!(!intent.wants_comedy);
        let rendered = directive.render_markdown().expect("rendered");
        assert!(!rendered.contains("not funny, it has failed"));

        let dry_gallows = StyleDirective::assemble(
            "Grimdark",
            "novel",
            "War drama with dry gallows humor and occasional biting humour.",
            vec![],
            vec![],
            vec![],
            None,
        );
        assert!(!dry_gallows.intent().wants_comedy);

        let comedy_humorous = StyleDirective::assemble(
            "Fantasy",
            "webnovel",
            "Humorous fantasy adventure about a bumbling alchemist.",
            vec![],
            vec![],
            vec![],
            None,
        );
        assert!(comedy_humorous.intent().wants_comedy);
    }
}
