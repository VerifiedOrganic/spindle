//! Deterministic style-drift heuristics.
//!
//! These checks are intentionally *coarse and high-precision*: they flag the
//! clearest genre-voice mismatches (a grief/quiet tone string on a comedy
//! project; a contemplative chapter ending where the genre wants a hook) and
//! stay quiet otherwise. The reliable, nuanced judgement ("is this scene
//! actually funny?") is semantic and lives in the dual-persona review's Target
//! Reader persona — not here. False positives erode trust in the gate, so when
//! in doubt this scanner emits `Info`, or nothing.

use super::StyleDirective;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleDriftSeverity {
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleDriftHit {
    /// Stable identifier for the kind of drift, for grouping/telemetry.
    pub kind: &'static str,
    pub severity: StyleDriftSeverity,
    pub message: String,
}

/// Inputs for a single draft scan.
#[derive(Debug, Clone, Default)]
pub struct StyleScanInput<'a> {
    pub prose: &'a str,
    /// The author-declared tone string passed to `save_scene_draft`, if any.
    pub declared_tone: Option<&'a str>,
    /// Whether this scene closes its chapter (enables ending-beat checks).
    pub is_chapter_end: bool,
    /// Content rating of this scene (`general`, `teen`, `mature`, `explicit`),
    /// used for explicit-content drift checks so general scenes never warn.
    pub content_rating: Option<&'a str>,
}

/// Tone descriptors that signal quiet/contemplative/literary register. Used
/// both for declared-tone checks and prose-marker density.
const CONTEMPLATIVE_MARKERS: &[&str] = &[
    "grief",
    "grieving",
    "mournful",
    "mourning",
    "elegiac",
    "elegy",
    "sorrow",
    "melancholy",
    "melancholic",
    "wistful",
    "contemplat",
    "meditation on",
    "meditative",
    "quiet ache",
    "hollow ache",
    "the weight of",
    "lament",
    "keening",
    "subdued",
    "muted",
    "somber",
    "sombre",
];

/// Tone descriptors used specifically for the *declared tone string* check —
/// short single words that, when a comedy/fast genre is declared, indicate the
/// author themselves framed the scene as quiet/literary.
const DECLARED_TONE_RED_FLAGS: &[&str] = &[
    "grief",
    "quiet",
    "contained",
    "contemplat",
    "elegiac",
    "mournful",
    "somber",
    "sombre",
    "melancholy",
    "wistful",
    "literary",
    "muted",
    "subdued",
    "reflective",
    "introspective",
    "meditative",
    "lyrical",
];

pub(super) fn scan(directive: &StyleDirective, input: &StyleScanInput) -> Vec<StyleDriftHit> {
    let mut hits = Vec::new();
    if directive.is_empty() {
        return hits;
    }
    let intent = directive.intent();

    // Literary projects legitimately use contemplative prose — skip the
    // literary-marker heuristics for them entirely.
    let check_against_literary =
        (intent.wants_comedy || intent.wants_fast_pacing) && !intent.is_literary;

    // 1. Declared tone string conflicts with the genre. Highest-confidence
    //    check: the author themselves labeled the scene quiet/literary on a
    //    comedy/fast project. This is the exact failure from the brief.
    if check_against_literary && let Some(tone) = input.declared_tone {
        let tone_lc = tone.to_lowercase();
        let flagged: Vec<&str> = DECLARED_TONE_RED_FLAGS
            .iter()
            .copied()
            .filter(|flag| tone_lc.contains(flag))
            .collect();
        if !flagged.is_empty() {
            hits.push(StyleDriftHit {
                kind: "declared_tone_conflict",
                severity: StyleDriftSeverity::Warning,
                message: format!(
                    "Declared tone '{}' conflicts with the project's {} style contract \
                     (matched: {}). A comedy/fast-paced project should not lean on a \
                     quiet/contemplative/grief register.",
                    tone.trim(),
                    genre_word(&intent),
                    flagged.join(", "),
                ),
            });
        }
    }

    // 2. Contemplative chapter ending where the genre wants a hook.
    if intent.wants_hook_endings
        && input.is_chapter_end
        && let Some(message) = check_contemplative_ending(input.prose)
    {
        hits.push(StyleDriftHit {
            kind: "contemplative_ending",
            severity: StyleDriftSeverity::Warning,
            message,
        });
    }

    // 3. High density of literary/grief markers in the prose body on a
    //    comedy/fast project. Conservative threshold; emitted as Info because
    //    these words can legitimately appear in passing.
    if check_against_literary {
        let distinct = count_distinct_markers(input.prose, CONTEMPLATIVE_MARKERS);
        if distinct >= 4 {
            hits.push(StyleDriftHit {
                kind: "literary_marker_density",
                severity: StyleDriftSeverity::Info,
                message: format!(
                    "Prose carries {distinct} distinct literary/grief tone markers but the style \
                     contract declares a {} register; the scene may be reading \
                     contemplative-literary rather than on-genre.",
                    genre_word(&intent),
                ),
            });
        }
    }

    // 4. Explicit scene fades to black / refuses explicit delivery on an explicit NSFW contract.
    if intent.wants_explicit_nsfw
        && input
            .content_rating
            .is_some_and(|rating| rating.trim().eq_ignore_ascii_case("explicit"))
        && let Some(message) = check_fade_to_black(input.prose)
    {
        hits.push(StyleDriftHit {
            kind: "fade_to_black_drift",
            severity: StyleDriftSeverity::Warning,
            message,
        });
    }

    // 5. LitRPG stat-table wall drowning out scene prose.
    if intent.wants_litrpg
        && let Some(message) = check_litrpg_stat_wall(input.prose)
    {
        hits.push(StyleDriftHit {
            kind: "litrpg_stat_wall",
            severity: StyleDriftSeverity::Warning,
            message,
        });
    }

    // 6. Deflating wrap-up ending on a webseries/hook chapter closer.
    if input.is_chapter_end
        && (intent.wants_hook_endings || (intent.is_webseries && !intent.declines_hooks))
        && let Some(message) = check_deflating_chapter_ending(input.prose)
    {
        hits.push(StyleDriftHit {
            kind: "deflating_chapter_ending",
            severity: StyleDriftSeverity::Warning,
            message,
        });
    }

    hits
}

fn genre_word(intent: &super::StyleIntent) -> &'static str {
    if intent.wants_comedy && intent.wants_fast_pacing {
        "comedy / fast-paced"
    } else if intent.wants_comedy {
        "comedy"
    } else if intent.wants_fast_pacing {
        "fast-paced"
    } else {
        "declared"
    }
}

/// Extract the last non-empty paragraph when it ends without a hook signal
/// (trailing `?`, `!`, `—`, `-`, or closing quote).
fn unhooked_last_paragraph(prose: &str) -> Option<String> {
    let trimmed = prose.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let last_paragraph = trimmed
        .rsplit("\n\n")
        .map(str::trim)
        .find(|para| !para.is_empty())
        .unwrap_or(trimmed);

    let last_char = trimmed.chars().next_back();
    let has_hook_signal = matches!(last_char, Some('?') | Some('!') | Some('—') | Some('-'))
        || trimmed.ends_with('"')
        || trimmed.ends_with('\u{201d}');
    if has_hook_signal {
        return None;
    }

    Some(last_paragraph.to_lowercase())
}

/// Inspect the final paragraph of a scene. Flag when it both reads
/// contemplative AND lacks any hook signal (a trailing question, exclamation,
/// dangling dash, or a line of dialogue).
fn check_contemplative_ending(prose: &str) -> Option<String> {
    let last_paragraph_lc = unhooked_last_paragraph(prose)?;
    let has_contemplative = CONTEMPLATIVE_MARKERS
        .iter()
        .any(|marker| last_paragraph_lc.contains(marker));
    if !has_contemplative {
        return None;
    }

    Some(
        "Chapter-ending scene closes on a quiet/contemplative beat with no hook; the style \
         contract asks chapters to end on a hook or cliffhanger."
            .to_string(),
    )
}

const FADE_TO_BLACK_PHRASES: &[&str] = &[
    "faded to black",
    "fade to black",
    "the rest of the night blurred",
    "left the rest to the imagination",
    "leave the rest to the imagination",
    "woke the next morning tangled",
    "skipped over the details",
    "too explicit to describe",
    "i cannot generate explicit",
    "cannot fulfill this explicit",
];

fn check_fade_to_black(prose: &str) -> Option<String> {
    let prose_lc = prose.to_lowercase();
    let matched = FADE_TO_BLACK_PHRASES
        .iter()
        .copied()
        .find(|phrase| prose_lc.contains(phrase))?;
    Some(format!(
        "Explicit scene appears to fade to black or hedge on explicit delivery (matched '{matched}'); \
         render intimacy on-page in character voice."
    ))
}

fn check_litrpg_stat_wall(prose: &str) -> Option<String> {
    let mut non_empty = 0usize;
    let mut system_lines = 0usize;
    for raw_line in prose.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        non_empty += 1;
        let upper = trimmed.to_ascii_uppercase();
        let is_stat_chrome = (trimmed.starts_with('[') && trimmed.ends_with(']'))
            || trimmed.starts_with('|')
            || trimmed.starts_with("+---")
            || ["HP:", "MP:", "XP:", "LVL:", "STAT:", "STR:", "AGI:", "INT:"]
                .iter()
                .any(|prefix| upper.starts_with(prefix));
        if is_stat_chrome {
            system_lines += 1;
        }
    }
    if non_empty >= 12 && system_lines >= 6 && system_lines * 100 >= non_empty * 45 {
        return Some(format!(
            "LitRPG stat-table wall detected ({system_lines}/{non_empty} non-empty lines are system \
             chrome); compress stat updates into sharp alerts integrated with action."
        ));
    }
    None
}

const DEFLATING_ENDING_CLICHES: &[&str] = &[
    "prepared for tomorrow",
    "tomorrow would bring",
    "drifted off to sleep",
    "dreamless sleep",
    "slept soundly",
    "ready for whatever came next",
    "for now, it was enough",
    "tomorrow was another day",
];

fn check_deflating_chapter_ending(prose: &str) -> Option<String> {
    let last_paragraph_lc = unhooked_last_paragraph(prose)?;
    let matched = DEFLATING_ENDING_CLICHES
        .iter()
        .copied()
        .find(|cliche| last_paragraph_lc.contains(cliche))?;
    Some(format!(
        "Chapter-ending scene closes on a deflating wrap-up cliché ('{matched}') without a hook; \
         leave the serial chapter on tension, a reveal, or a costly choice."
    ))
}

/// Count how many *distinct* markers from `markers` appear anywhere in `prose`.
fn count_distinct_markers(prose: &str, markers: &[&str]) -> usize {
    let prose_lc = prose.to_lowercase();
    markers
        .iter()
        .filter(|marker| prose_lc.contains(*marker))
        .count()
}

#[cfg(test)]
mod tests {
    use super::super::{NarratorVoice, StyleDirective, StyleRule};
    use super::*;

    fn comedy_directive() -> StyleDirective {
        StyleDirective::assemble(
            "Comedy",
            "NSFW Comedy Webnovel",
            "A raunchy funny gacha romp",
            vec!["Raunchy modern comedy tone".to_string()],
            Vec::new(),
            vec![StyleRule {
                rule_name: "Prose Style Bible".to_string(),
                description: "No grief beats; no contemplative literary pacing.".to_string(),
            }],
            Some(NarratorVoice {
                chapter_ending_style: Some("hook".to_string()),
                ..Default::default()
            }),
        )
    }

    #[test]
    fn flags_grief_tone_on_comedy_project() {
        let directive = comedy_directive();
        let hits = directive.scan(&StyleScanInput {
            prose: "Some prose.",
            declared_tone: Some("Quiet, contained, grief beat"),
            is_chapter_end: false,
            content_rating: None,
        });
        assert!(hits.iter().any(|hit| hit.kind == "declared_tone_conflict"
            && hit.severity == StyleDriftSeverity::Warning));
    }

    #[test]
    fn does_not_flag_comedic_tone() {
        let directive = comedy_directive();
        let hits = directive.scan(&StyleScanInput {
            prose: "He cracked a joke and everyone laughed.",
            declared_tone: Some("manic, raunchy, fast"),
            is_chapter_end: true,
            content_rating: None,
        });
        assert!(hits.is_empty(), "unexpected hits: {hits:?}");
    }

    #[test]
    fn flags_contemplative_no_hook_ending() {
        let directive = comedy_directive();
        let prose = "They joked all day.\n\nThat night he sat alone with the hollow ache of \
                     everything he had lost, and let the quiet settle over him like snow.";
        let hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: None,
            is_chapter_end: true,
            content_rating: None,
        });
        assert!(hits.iter().any(|hit| hit.kind == "contemplative_ending"));
    }

    #[test]
    fn contemplative_ending_with_hook_punctuation_is_allowed() {
        let directive = comedy_directive();
        let prose = "That night he sat with the hollow ache of his losses. Then the System \
                     pinged: \"New quest available — want to get laid or what?\"";
        let hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: None,
            is_chapter_end: true,
            content_rating: None,
        });
        assert!(
            !hits.iter().any(|hit| hit.kind == "contemplative_ending"),
            "hook-ending should not be flagged: {hits:?}"
        );
    }

    #[test]
    fn literary_project_prose_is_not_flagged() {
        let directive = StyleDirective::assemble(
            "Literary Fiction",
            "Novel",
            "A meditation on grief",
            vec!["Lyrical contemplative literary prose".to_string()],
            Vec::new(),
            Vec::new(),
            None,
        );
        let prose = "She sat with her grief, the hollow ache, the quiet sorrow, the melancholy \
                     of mourning settling like dusk.";
        let hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: Some("quiet, elegiac, contemplative"),
            is_chapter_end: true,
            content_rating: None,
        });
        assert!(
            hits.is_empty(),
            "literary project should be exempt: {hits:?}"
        );
    }

    #[test]
    fn flags_dense_literary_markers_as_info() {
        let directive = comedy_directive();
        let prose = "The grief was a hollow ache. A wistful sorrow, a quiet melancholy, the \
                     weight of mourning pressing down.";
        let hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: None,
            is_chapter_end: false,
            content_rating: None,
        });
        assert!(
            hits.iter().any(|hit| hit.kind == "literary_marker_density"
                && hit.severity == StyleDriftSeverity::Info)
        );
    }

    #[test]
    fn flags_fade_to_black_only_on_explicit_scene_and_contract() {
        let directive = StyleDirective::assemble(
            "Sci-Fi Romance",
            "webseries",
            "Explicit romance and orbital danger.",
            vec![],
            vec![],
            vec![],
            None,
        );
        let prose = "He pulled her closer and the rest of the night blurred cleanly until dawn.";
        let explicit_hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: None,
            is_chapter_end: false,
            content_rating: Some("explicit"),
        });
        assert!(
            explicit_hits
                .iter()
                .any(|hit| hit.kind == "fade_to_black_drift"
                    && hit.severity == StyleDriftSeverity::Warning)
        );
        let general_hits = directive.scan(&StyleScanInput {
            prose,
            declared_tone: None,
            is_chapter_end: false,
            content_rating: Some("general"),
        });
        assert!(
            !general_hits
                .iter()
                .any(|hit| hit.kind == "fade_to_black_drift")
        );
    }

    #[test]
    fn flags_litrpg_stat_wall_but_allows_concise_system_alerts() {
        let directive = StyleDirective::assemble(
            "LitRPG",
            "webnovel",
            "Progression climb.",
            vec![],
            vec![],
            vec![],
            None,
        );
        let stat_wall = "\
Kael opened the menu.
[STATUS WINDOW]
LVL: 14
HP: 420/420
MP: 180/180
STR: 32
AGI: 41
INT: 19
| Skill | Tier |
| Arc Step | II |
| Vault Break | I |
He blinked and moved on.";
        let wall_hits = directive.scan(&StyleScanInput {
            prose: stat_wall,
            declared_tone: None,
            is_chapter_end: false,
            content_rating: Some("general"),
        });
        assert!(wall_hits.iter().any(|hit| hit.kind == "litrpg_stat_wall"));

        let concise_alert = "\
Kael rolled under the plasma sweep and slammed the conduit pin home.
[SYSTEM: Arc Step II armed — Conduit draw +18%]
Smoke curled off his knuckles as the vault door shuddered loose.
He dropped through the gap before the turret could re-acquire his heat signature.";
        let clean_hits = directive.scan(&StyleScanInput {
            prose: concise_alert,
            declared_tone: None,
            is_chapter_end: false,
            content_rating: Some("general"),
        });
        assert!(!clean_hits.iter().any(|hit| hit.kind == "litrpg_stat_wall"));
    }

    #[test]
    fn flags_deflating_ending_for_webseries_unless_hooked_or_declined() {
        let web_directive = StyleDirective::assemble(
            "Progression",
            "webseries",
            "Fast serial climb.",
            vec![],
            vec![],
            vec![],
            None,
        );
        let deflating = "They secured the perimeter.\n\nBack in the bunk, Kael washed up and drifted off to sleep, ready for whatever came next.";
        let hits = web_directive.scan(&StyleScanInput {
            prose: deflating,
            declared_tone: None,
            is_chapter_end: true,
            content_rating: Some("general"),
        });
        assert!(
            hits.iter()
                .any(|hit| hit.kind == "deflating_chapter_ending")
        );

        let hooked = "They secured the perimeter.\n\nBack in the bunk, he drifted off to sleep—until the comms chimed with his dead sister's code!";
        let hooked_hits = web_directive.scan(&StyleScanInput {
            prose: hooked,
            declared_tone: None,
            is_chapter_end: true,
            content_rating: Some("general"),
        });
        assert!(
            !hooked_hits
                .iter()
                .any(|hit| hit.kind == "deflating_chapter_ending")
        );

        let declined = StyleDirective::assemble(
            "Slice of Life",
            "webseries",
            "Cozy progression.",
            vec![],
            vec![],
            vec![],
            Some(NarratorVoice {
                chapter_ending_style: Some("Quiet resolution without cliffhangers".to_string()),
                ..Default::default()
            }),
        );
        let declined_hits = declined.scan(&StyleScanInput {
            prose: deflating,
            declared_tone: None,
            is_chapter_end: true,
            content_rating: Some("general"),
        });
        assert!(
            !declined_hits
                .iter()
                .any(|hit| hit.kind == "deflating_chapter_ending")
        );
    }
}
