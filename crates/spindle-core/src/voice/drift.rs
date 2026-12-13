use crate::character_mentions::normalize_alias;
use crate::models::{CharacterVoiceProfileData, TextByteRange, VoiceDriftFinding, VoiceDriftKind};
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceDriftCharacter {
    pub id: String,
    pub name: String,
}

pub fn character_present_in_scene(scene_text: &str, character: &VoiceDriftCharacter) -> bool {
    character_present_with_aliases(scene_text, &character_aliases(&character.name))
}

/// Presence check with resolver-provided aliases (full/forename/surname/cast
/// nicknames, already de-ambiguated by the caller).
pub fn character_present_with_aliases(scene_text: &str, aliases: &[String]) -> bool {
    aliases
        .iter()
        .filter(|alias| !alias.trim().is_empty())
        .any(|alias| contains_alias(scene_text, alias))
}

pub fn check_voice_drift(
    scene_text: &str,
    character: &VoiceDriftCharacter,
    voice_profile: &CharacterVoiceProfileData,
) -> Vec<VoiceDriftFinding> {
    if !character_present_in_scene(scene_text, character) {
        return Vec::new();
    }

    let dialogue_ranges = attributed_dialogue_ranges(scene_text, character);
    if dialogue_ranges.is_empty() {
        // We only emit character-specific findings when dialogue is attributable.
        return Vec::new();
    }

    let mut findings = Vec::new();
    for phrase in voice_profile
        .forbidden_words
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
    {
        let Some(regex) = build_case_insensitive_literal_regex(phrase) else {
            continue;
        };
        for quote in &dialogue_ranges {
            if quote.end <= quote.start || quote.end > scene_text.len() {
                continue;
            }
            let excerpt = &scene_text[quote.start..quote.end];
            for mat in regex.find_iter(excerpt) {
                findings.push(VoiceDriftFinding {
                    character_id: character.id.clone(),
                    character_name: character.name.clone(),
                    kind: VoiceDriftKind::ForbiddenPhrase,
                    message: format!(
                        "Character '{}' uses forbidden phrase '{}'.",
                        character.name, phrase
                    ),
                    forbidden_phrase: Some(phrase.to_string()),
                    matched_text: Some(excerpt[mat.start()..mat.end()].to_string()),
                    byte_range: Some(TextByteRange {
                        start: quote.start + mat.start(),
                        end: quote.start + mat.end(),
                    }),
                });
            }
        }
    }
    findings
}

/// Byte ranges of the dialogue attributed to `character` in `scene_text`.
///
/// Extracted from [`check_voice_drift`]'s internal attribution pass so the
/// audience-direction `secret_leak` audit can reuse the exact same
/// speaker-attribution machinery — a secret must not leak into an out-of-circle
/// character's *attributed* dialogue. Behaviour-preserving: `check_voice_drift`
/// still routes through this helper, so its regression suite is unaffected.
pub fn attributed_dialogue_ranges(
    scene_text: &str,
    character: &VoiceDriftCharacter,
) -> Vec<TextByteRange> {
    attributed_dialogue_ranges_for_aliases(scene_text, &character_aliases(&character.name))
}

/// Attribution with resolver-provided aliases. Kept separate so secret_leak
/// and voice drift share the same quote-window machinery and ambiguity rules.
pub fn attributed_dialogue_ranges_for_aliases(
    scene_text: &str,
    aliases: &[String],
) -> Vec<TextByteRange> {
    let mut ranges = Vec::new();
    collect_attributed_ranges(
        scene_text,
        r#""([^"]+)""#,
        &mut ranges,
        |before, after, _, _, _| loose_speech_tag(aliases, before, after),
    );
    collect_attributed_ranges(
        scene_text,
        r#"“([^”]+)”"#,
        &mut ranges,
        |before, after, _, _, _| loose_speech_tag(aliases, before, after),
    );
    ranges
}

/// Dialogue with an adjacent explicit speaker tag. Use this narrower
/// attribution when a diagnostic asserts what a particular person knows.
pub(crate) fn directly_attributed_dialogue_ranges(
    scene_text: &str,
    aliases: &[String],
    resolve_pronoun: impl Fn(&str) -> bool,
    assert_intro: impl Fn(usize, Option<&str>) -> bool,
) -> Vec<TextByteRange> {
    dialogue_ranges_for_tags(scene_text, aliases, resolve_pronoun, true, assert_intro)
}

/// Dialogue licensed by an adjacent antecedent and a pronoun tag.
pub(crate) fn pronoun_attributed_dialogue_ranges(
    scene_text: &str,
    aliases: &[String],
    resolve_pronoun: impl Fn(&str) -> bool,
    assert_intro: impl Fn(usize, Option<&str>) -> bool,
) -> Vec<TextByteRange> {
    dialogue_ranges_for_tags(scene_text, aliases, resolve_pronoun, false, assert_intro)
}

fn dialogue_ranges_for_tags(
    scene_text: &str,
    aliases: &[String],
    resolve_pronoun: impl Fn(&str) -> bool,
    include_named_tags: bool,
    assert_intro: impl Fn(usize, Option<&str>) -> bool,
) -> Vec<TextByteRange> {
    if aliases.is_empty() || !scene_text.contains(['"', '“']) {
        return Vec::new();
    }
    let verbs = direct_speech_verbs();
    let manner = speech_manner_pattern();
    let spacing = format!(r"\s+(?:{manner}\s+)?");
    // These verbs introduce an object. The name after them is a recipient;
    // only the subject-before-verb form can identify a speaker.
    let addressed = format!(r"(?P<addressed>{ADDRESSED_SPEECH_VERBS})\b");
    let Ok(pronoun_tag) = regex::Regex::new(&format!(
        r"(?i)^(?:(?:he|she|they){spacing}(?:{verbs})\b|(?:he|she){spacing}{addressed})"
    )) else {
        return Vec::new();
    };
    let named_tags = if include_named_tags {
        let names = aliases
            .iter()
            .map(|name| regex::escape(name))
            .collect::<Vec<_>>()
            .join("|");
        [
            regex::RegexBuilder::new(&format!(
                r"(?i)\b(?:(?:{names}){spacing}(?:{verbs})|(?:{verbs}){spacing}(?:{names}))\b"
            ))
            .size_limit(1 << 16)
            .build()
            .ok(),
            regex::RegexBuilder::new(&format!(r"(?i)\b(?:{names}){spacing}{addressed}"))
                .size_limit(1 << 16)
                .build()
                .ok(),
        ]
    } else {
        [None, None]
    };
    let reporting_narration = std::cell::OnceCell::new();
    let is_asserted = |suffix: &str, context: &str, quote: &str, narration: &str| {
        let tag_tail = reporting_clause(suffix);
        CONDITIONAL_TAIL.captures_iter(tag_tail).all(|qualifier| {
            qualifier.name("separator").is_some()
                && qualifier.name("plain").is_some_and(|opening| {
                    independent_conditional_tail(
                        &tag_tail[opening.end()..],
                        aliases,
                        context,
                        narration,
                        quote,
                        qualifier.name("contrast").is_some()
                            && opening.as_str().eq_ignore_ascii_case("if"),
                    )
                })
        })
    };
    let attributed = |window: &QuoteWindow<'_>| {
        let QuoteWindow {
            before: before_quote,
            after,
            text: quote,
            narration,
            start: quote_start,
            ..
        } = *window;
        let (before, complete_start) = dialogue_prefix(before_quote, narration, quote_start);
        // Whitespace after a colon can display the quotation separately.
        // Keep the actual introduction within its own paragraph and quote window.
        let trimmed_before = before_quote.trim_end();
        let colon_intro = (include_named_tags && trimmed_before.ends_with(':'))
            .then(|| dialogue_prefix(trimmed_before, narration, quote_start).0);
        let named_before = colon_intro.unwrap_or(before);
        // A tag ending in a colon before the next opening quote can introduce
        // that quote. A comma, question or exclamation can also join the tag
        // to the current quotation.
        let introduces_next = after.trim_end().ends_with(':')
            && !quote.trim_end().ends_with([',', '!', '?'])
            && scene_text[window.end + after.len()..].starts_with(['"', '“']);
        let after_quote = paragraph_breaks(after)
            .next()
            .map_or(after, |end| &after[..end.start]);
        let after = after_quote
            .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '—'));
        let asserted_tag = |matched: &regex::Captures<'_>| {
            let full = matched.get(0).expect("capture includes the complete tag");
            full.start() == 0
                && speech_tag_tail(&after[full.end()..], matched, aliases).is_some_and(|suffix| {
                    !suffix.starts_with(['\'', '’'])
                        && !(introduces_next && suffix.trim() == ":")
                        && is_asserted(suffix, before, quote, narration)
                })
        };
        let named_intro = named_tags.iter().flatten().find_map(|tag| {
            tag.captures_iter(named_before).find_map(|matched| {
                let full = matched.get(0).expect("capture includes the complete tag");
                (speech_tag_tail(&named_before[full.end()..], &matched, aliases)
                    .is_some_and(str::is_empty)
                    && is_asserted(after_quote, &named_before[..full.start()], quote, narration))
                .then_some(full.start())
            })
        });
        if let Some(tag_start) = named_intro {
            let assert_named_intro = |frame: &str| {
                let clause = frame.rsplit(['.', '!', '?', ';']).next().unwrap_or("");
                !starts_reporting_condition(clause)
                    && !LEADING_HYPOTHETICAL_REPORT.is_match(clause)
                    && assert_intro(quote_start, Some(frame))
            };
            // A break in the adjacent window is already outside earlier
            // quotes and starts the reporting paragraph.
            let paragraph = paragraph_start(trimmed_before);
            if paragraph > 0 || before_quote.len() == quote_start {
                return assert_named_intro(&trimmed_before[paragraph..]);
            }
            // The scope of the assertion can extend past the adjacent tag window.
            let narration = reporting_narration.get_or_init(|| ReportingNarration::new(scene_text));
            let intro_end = quote_start - (before_quote.len() - trimmed_before.len());
            let intro_start = quote_start - before_quote.len() + paragraph + tag_start;
            return assert_named_intro(&narration.frame(
                scene_text,
                intro_start,
                intro_end,
                aliases,
            ));
        }
        if let Some((previous, tag)) = preceding_dialogue_tag(before, complete_start)
            && pronoun_tag.captures(tag).is_some_and(|matched| {
                let end = matched
                    .get(0)
                    .expect("capture includes the complete tag")
                    .end();
                speech_tag_tail(&tag[end..], &matched, aliases).is_some_and(str::is_empty)
            })
            && resolve_pronoun(previous)
        {
            return is_asserted(after_quote, before, quote, narration)
                && assert_intro(quote_start, Some(tag));
        }
        let postposed_tag = named_tags.iter().flatten().any(|tag| {
            tag.captures(after)
                .is_some_and(|matched| asserted_tag(&matched))
        }) || (pronoun_tag
            .captures(after)
            .is_some_and(|matched| asserted_tag(&matched))
            && preceding_dialogue_sentence(before, complete_start).is_some_and(&resolve_pronoun));
        postposed_tag && assert_intro(quote_start, None)
    };
    let mut ranges = Vec::new();
    for pattern in DIALOGUE_PATTERNS {
        for_each_quote(scene_text, pattern, |window| {
            if attributed(&window) {
                ranges.push(window.range);
            }
        });
    }
    ranges.sort_by_key(|range| range.start);
    ranges
}

const DIALOGUE_PATTERNS: [&str; 2] = [r#""([^"]+)""#, r#"“([^”]+)”"#];

fn quotation_has_terminal_punctuation(text: &str) -> bool {
    text.trim_end_matches(['"', '”'])
        .trim_end()
        .ends_with(['.', '!', '?', '…', '—'])
}

struct ReportingNarration {
    text: String,
    boundaries: Vec<usize>,
    quotations: Vec<ReportingQuotation>,
}

struct ReportingQuotation {
    range: std::ops::Range<usize>,
    may_end_sentence: bool,
}

const TEMPORAL_PREPOSITION: &str =
    r"(?i:(?:(?:just|right|\p{L}+ly)\s+)*(?:on|upon|after|before|while)\s+)";
const TEMPORAL_PARTICIPLE: &str = r"(?:\p{Ll}[\p{L}\p{M}]*ly\s+)*\p{Ll}[\p{L}\p{M}]*ing\b";
const REPORTING_NAME_PART: &str =
    r"\p{Lu}[\p{L}\p{M}]*(?:['’\x{2010}\x{2011}-]\p{L}[\p{L}\p{M}]*)*";

fn opens_temporal_introduction(narration: &str) -> bool {
    let condition = CONDITIONAL_TAIL
        .find(narration)
        .filter(|condition| condition.start() == 0);
    condition
        .or_else(|| LEADING_REPORTING_HEDGE.find(narration))
        .or_else(|| LEADING_HYPOTHETICAL_REPORT.find(narration))
        .is_some_and(|qualifier| {
            opens_temporal_adjunct(&narration[qualifier.end()..], condition.is_some())
        })
}

fn opens_temporal_adjunct(adjunct: &str, conditional: bool) -> bool {
    static PARTICIPIAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(r"^{TEMPORAL_PREPOSITION}{TEMPORAL_PARTICIPLE}"))
            .expect("static participial temporal introduction")
    });
    static FINITE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:(?:just|right|\p{L}+ly)\s+)*(?:after|before|while)\s+")
            .expect("static finite temporal introduction")
    });
    let adjunct = adjunct.trim_start_matches(|ch: char| ch.is_whitespace() || ch == ',');
    // A comma adjacent to the opening quote can belong to its speech tag.
    // A following clause in the narration can complete the temporal adjunct.
    let adjunct = adjunct.trim_end().trim_end_matches(',');
    if let Some((_, continuation)) = adjunct.split_once(',')
        && !continuation.trim().is_empty()
    {
        return false;
    }
    if let Some(intro) = PARTICIPIAL.find(adjunct) {
        return !has_temporal_consequence(&adjunct[intro.end()..]);
    }
    FINITE.find(adjunct).is_some_and(|intro| {
        let clause = &adjunct[intro.end()..];
        finite_clause(clause).is_some_and(|(_, predicate)| {
            !(has_temporal_consequence(clause)
                || conditional && has_unmarked_temporal_command(predicate))
        })
    })
}

fn has_unmarked_temporal_command(predicate: &str) -> bool {
    // An intransitive time-clause predicate can be followed by an outer
    // subject, a complete condition, and a bare command. A verb that takes
    // a clause or bare infinitive leaves the quotation's scope ambiguous.
    const ADVERB: &str =
        r"\p{L}+ly|again|already|also|always|even|ever|just|never|often|once|only|still|sometimes";
    static COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s+(?:\p{{L}}+ly\s+)*
                (?:arriv(?:ed|es?)|depart(?:ed|s)?|return(?:ed|s)?|speak(?:s)?|spoke|vanish(?:ed|es?))\s+
                (?:i|you|he|she|it|we|they)\s+(?:(?:{ADVERB})\s+)*
                (?:lack|lose|need|require|risk|seek|want)s?\s+
                (?:(?:a|an|the|any|some|his|her|our|their|your)\s+)?(?P<object>\p{{L}}+)
                \s+(?:say|shout|yell|call|repeat|cry|scream|whisper)\s*:?\s*$",
        ))
        .expect("static completed finite condition with an unmarked command")
    });
    static NON_OBJECT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?i)^(?:{ADVERB}|aloud|first|next|not|now|out|then)$"
        ))
        .expect("static modifier before a quoted verb complement")
    });
    COMMAND.captures(predicate).is_some_and(|command| {
        let object = &command["object"];
        !FUNCTION_WORD.is_match(object) && !NON_OBJECT.is_match(object)
    })
}

fn has_temporal_consequence(tail: &str) -> bool {
    static CONSEQUENCE_MARKER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?x)(?:[—–:]|--|\s+(?i:then|just)\b)\s*\p{L}+(?:\s+\p{L}+)*\s*:?\s*$")
            .expect("static conditional consequence marker")
    });
    static BARE_COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\s+\p{Ll}\p{L}*\s*:?\s*$").expect("static unmarked command")
    });
    static CONDITION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)\b(?P<object>\p{L}+)\s+
                (?P<clause>(?:(?P<pronoun>(?i:i|you|he|she|it|we|they))|\p{Lu}\p{Ll}+(?:\s+\p{Lu}\p{Ll}+){0,2})
                \s+(?P<head>\p{L}+)(?:\s+\p{L}+){0,2})\b",
        )
        .expect("static finite clause after a temporal adjunct")
    });
    static PREDICATE_WITH_OBJECT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?ix)^\p{L}+\s+(?:(?P<definite>the)|a|an|his|her|its|their|my|our|your)
                    \s+(?P<nominal>\p{L}+)$",
            )
            .expect("static simple object before an unmarked command")
        });

    // The preceding quotation can close the condition only if its
    // introductory adjunct has been followed by a full conditional clause.
    let marker = CONSEQUENCE_MARKER.find(tail);
    let Some(consequence) = marker.or_else(|| BARE_COMMAND.find(tail)) else {
        return false;
    };
    let condition = tail[..consequence.start()].trim_end();
    let Some(matched) = CONDITION.captures(condition) else {
        return false;
    };
    static EMBEDDED_CLAUSE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)\b(?:
                (?i:who|whom|whose|which|how|where|why)\s+\p{L}
                |(?i:that)\s+(?:(?i:i|you|he|she|it|we|they|the|a|an|his|her|their)\b|\p{Lu}\p{L}+)
            )",
        )
        .expect("static relative or complement in a temporal adjunct")
    });
    let head = matched.name("head").expect("captured predicate head");
    // The predicate must be outside any overt relative or complement
    // opened in the adjunct. Its own object can still contain a clause.
    if matched["object"].eq_ignore_ascii_case("that")
        || EMBEDDED_CLAUSE.is_match(&condition[..head.start()])
    {
        return false;
    }
    let is_finite = finite_clause(&matched["clause"]).is_some();
    if let Some(marker) = marker {
        // A dash or colon after an overt subject and verb can also divide
        // a short condition whose predicate has no determiner or auxiliary.
        return is_finite
            || (marker.as_str().starts_with(['—', '–', '-', ':'])
                && matched.name("pronoun").is_some()
                && head.as_str().starts_with(char::is_lowercase)
                && !FUNCTION_WORD.is_match(head.as_str()));
    }
    // The complete object marks the end of a condition before an
    // unmarked command. A degree modifier can still modify a relative.
    is_finite
        && PREDICATE_WITH_OBJECT
            .captures(&condition[head.start()..])
            .is_some_and(|object| {
                object.name("definite").is_none()
                    || !["most", "least"]
                        .iter()
                        .any(|degree| object["nominal"].eq_ignore_ascii_case(degree))
            })
}

impl ReportingNarration {
    fn new(source: &str) -> Self {
        static QUOTATIONS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(&DIALOGUE_PATTERNS.join("|")).expect("static dialogue patterns")
        });
        static TEMPORAL_COORDINATION: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(&format!(
                    r"(?i:^\s*(?:and|or)\s+)(?P<bare>$|{TEMPORAL_PARTICIPLE})?",
                ))
                .expect("static coordination in a temporal introduction")
            });
        let mut masked = source.as_bytes().to_vec();
        let mut quotations = Vec::new();
        let mut previous_end = 0;
        let mut starts_sentence = true;
        let mut open_condition = false;
        let mut temporal_intro = false;
        for quote in QUOTATIONS.find_iter(source) {
            let gap = &source[previous_end..quote.start()];
            let narration = gap[paragraph_start(gap)..]
                .rsplit(['.', '!', '?', ';'])
                .next()
                .unwrap_or("");
            let new_clause = starts_sentence || narration.len() < gap.len();
            if new_clause {
                open_condition = starts_reporting_condition(narration);
            }
            // A narrator comma can introduce the consequence. Punctuation
            // inside a quoted fragment leaves the outer condition open.
            open_condition = open_condition && !narration.contains(',');
            // A quote inside a time adjunct does not end the qualified
            // introduction, even when the quote ends in terminal punctuation.
            temporal_intro = if new_clause {
                opens_temporal_introduction(narration)
            } else {
                temporal_intro
                    && TEMPORAL_COORDINATION
                        .captures(narration)
                        .is_some_and(|coordination| {
                            coordination.name("bare").is_some()
                                || opens_temporal_adjunct(
                                    &narration[coordination.get(0).unwrap().end()..],
                                    open_condition,
                                )
                        })
            };
            let may_end_sentence =
                !temporal_intro && quotation_has_terminal_punctuation(quote.as_str());
            let restarts_narration = !open_condition
                && may_end_sentence
                && source[quote.end()..]
                    .trim_start()
                    .starts_with(char::is_uppercase);
            // Retain source offsets. The marker also prevents a quote on its
            // own line from creating a blank line when its words are masked.
            let range = quote.range();
            masked[range.clone()].fill(b' ');
            masked[range.start] = b'"';
            if restarts_narration {
                masked[range.end - 1] = b'.';
            }
            starts_sentence = restarts_narration;
            previous_end = range.end;
            quotations.push(ReportingQuotation {
                range,
                may_end_sentence,
            });
        }
        let text = String::from_utf8(masked).expect("ASCII masks replace complete UTF-8 spans");
        let mut boundaries: Vec<_> = paragraph_breaks(&text)
            .map(|range| range.end)
            .chain(
                text.match_indices(['.', '!', '?', ';'])
                    .map(|(offset, _)| offset + 1),
            )
            .collect();
        boundaries.sort_unstable();
        Self {
            text,
            boundaries,
            quotations,
        }
    }

    fn start(&self, end: usize) -> usize {
        let boundary = self.boundaries.partition_point(|&offset| offset <= end);
        self.boundaries[..boundary].last().copied().unwrap_or(0)
    }

    fn frame(
        &self,
        source: &str,
        tag_start: usize,
        end: usize,
        aliases: &[String],
    ) -> Cow<'_, str> {
        let preceding = self
            .quotations
            .partition_point(|quote| quote.range.end <= end);
        if let Some(outer) = self
            .quotations
            .get(preceding)
            .filter(|quote| quote.range.start < end)
        {
            // A mixed-style quotation can be attributed inside an enclosing
            // quote. Only completed quotes before that tag belong in the mask.
            let start = self.start(outer.range.start);
            let local_source = &source[start..end];
            let local = Self::new(local_source);
            return Cow::Owned(
                local
                    .frame(local_source, tag_start - start, local_source.len(), aliases)
                    .into_owned(),
            );
        }
        let start = self.start(end);
        if let Some(prior) = self.quotations[..preceding].last()
            && start <= prior.range.start
            && prior.range.end <= tag_start
            && independent_contrastive_report(
                &self.text[start..prior.range.start],
                &source[prior.range.end..tag_start],
                &source[tag_start..end],
                aliases,
            )
        {
            return Cow::Borrowed(&self.text[tag_start..end]);
        }
        // A matched introduction immediately after a terminal quote can
        // start a new report even after an earlier wish or condition. Any
        // intervening narration may still continue the earlier clause.
        let start = self.quotations[..preceding]
            .last()
            .filter(|prior| {
                prior.may_end_sentence
                    && start < prior.range.end
                    && prior.range.end <= tag_start
                    && source[prior.range.end..tag_start].trim().is_empty()
                    && source[tag_start..end].starts_with(char::is_uppercase)
            })
            .map_or(start, |prior| prior.range.end);
        Cow::Borrowed(&self.text[start..end])
    }
}

fn independent_contrastive_report(
    earlier: &str,
    continuation: &str,
    report: &str,
    aliases: &[String],
) -> bool {
    static EARLIER_REPORT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let verbs = direct_speech_verbs();
        // Require a complete first tag. A recipient can be a name, a
        // pronoun, or a simple noun phrase headed by a determiner.
        let recipient = format!(
            r"(?:
                {REPORTING_NAME_PART}(?:\s+{REPORTING_NAME_PART}){{0,2}}
                |(?i:me|you|him|her|us|them)
                |(?i:the|a|an|my|your|his|her|our|their|this|that)\s+
                    [\p{{L}}\p{{M}}'’-]+(?:\s+[\p{{L}}\p{{M}}'’-]+){{0,2}}
            )"
        );
        regex::Regex::new(&format!(
            r"(?x)^\s*(?P<name>{REPORTING_NAME_PART}(?:\s+{REPORTING_NAME_PART}){{0,2}}?)\s+
                (?:(?P<hedge>(?i:{REPORTING_HEDGES}))\s+)?
                (?:
                    (?i:{verbs})(?:\s+(?i:to)\s+{recipient})?
                    |(?i:{ADDRESSED_SPEECH_VERBS})\s+{recipient}
                )\s*[:,]?\s*$",
        ))
        .expect("static preposed speech report")
    });
    static SUBORDINATE_REASON: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^[\s,]*(?:because|since|as|while|although|though)\s+")
            .expect("static subordinator after a report")
    });
    static CONCESSIVE_OPENER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s*(?:although|(?:even\s+)?though)\s+")
            .expect("static concessive subordinator")
    });
    let Some((reason, after_comma)) = continuation.rsplit_once(',') else {
        return false;
    };
    let after_comma = after_comma.trim();
    let (earlier, closes_clause) = if let Some(opener) = CONCESSIVE_OPENER.find(earlier) {
        // An intervening narrator comma can open a new condition
        // between the subordinate reason and the second report.
        let reason = reason.trim_start_matches(|ch: char| ch.is_whitespace() || ch == ',');
        (
            &earlier[opener.end()..],
            after_comma.is_empty() && !reason.contains(','),
        )
    } else {
        (earlier, after_comma.eq_ignore_ascii_case("but"))
    };
    if !closes_clause
        || starts_reporting_condition(earlier)
        || LEADING_REPORTING_HEDGE.is_match(earlier)
        || LEADING_HYPOTHETICAL_REPORT.is_match(earlier)
        || SUBORDINATE_REASON.is_match(earlier)
    {
        return false;
    }
    let Some(tag) = EARLIER_REPORT.captures(earlier) else {
        return false;
    };
    if !((reason.trim().is_empty() && tag.name("hedge").is_some())
        || SUBORDINATE_REASON
            .find(reason)
            .is_some_and(|subordinator| finite_clause(&reason[subordinator.end()..]).is_some()))
    {
        return false;
    }
    let earlier_speaker = normalize_alias(&tag["name"]);
    let first_word = earlier_speaker.split_whitespace().next().unwrap_or("");
    // Capitalization at a sentence boundary does not establish a name.
    if FUNCTION_WORD.is_match(first_word)
        || matches!(
            first_word,
            "i" | "you"
                | "he"
                | "she"
                | "it"
                | "we"
                | "they"
                | "someone"
                | "somebody"
                | "the"
                | "a"
                | "an"
                | "once"
                | "until"
                | "whenever"
                | "whether"
        )
    {
        return false;
    }
    !aliases
        .iter()
        .any(|alias| normalize_alias(alias) == earlier_speaker)
        && aliases
            .iter()
            .any(|alias| window_has_name_prefix(report, alias))
}

fn window_has_name_prefix(report: &str, alias: &str) -> bool {
    report
        .get(..alias.len())
        .is_some_and(|name| name.eq_ignore_ascii_case(alias))
        && report[alias.len()..].starts_with(char::is_whitespace)
}

static CONDITIONAL_TAIL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)(?:^|(?P<separator>[,—–(]|--))\s*(?:(?P<contrast>but)\s+)?(?:(?P<plain>if|unless)|(?:even|only)\s+(?:if|unless)|provided\s+that)\b",
    )
    .expect("static speech qualifier pattern")
});

fn starts_reporting_condition(text: &str) -> bool {
    CONDITIONAL_TAIL
        .find(text)
        .is_some_and(|condition| condition.start() == 0)
}

const REPORTING_HEDGES: &str =
    "allegedly|apparently|maybe|perhaps|possibly|presumably|probably|seemingly|supposedly";

static LEADING_REPORTING_HEDGE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(r"(?i)^\s*(?:{REPORTING_HEDGES})\b"))
            .expect("static introductory reporting hedge")
    });

static LEADING_HYPOTHETICAL_REPORT: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(?:(?:just|now),?\s+)?(?:imagine|suppose|assume|pretend)\b(?:\s+that\b)?",
        )
        .expect("static introductory hypothetical command")
    });

// Match individual line endings first, so CRLF is one token. A paragraph
// separator is itself a boundary, while other line endings need a blank line.
fn paragraph_breaks(text: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    static LINE_END: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\r\n|[\r\n\u{85}\u{2028}\u{2029}]")
            .expect("static dialogue line-ending pattern")
    });
    let mut previous: Option<std::ops::Range<usize>> = None;
    LINE_END.find_iter(text).filter_map(move |end| {
        if end.as_str() == "\u{2029}" {
            previous = None;
            return Some(end.range());
        }
        let last = previous.replace(end.range())?;
        text[last.end..end.start()]
            .chars()
            .all(char::is_whitespace)
            .then_some(last.start..end.end())
    })
}

fn paragraph_start(text: &str) -> usize {
    paragraph_breaks(text)
        .last()
        .map_or(0, |boundary| boundary.end)
}

fn dialogue_prefix<'a>(before: &'a str, narration: &str, quote_start: usize) -> (&'a str, bool) {
    let start = paragraph_start(before);
    let complete_start = start > 0 || before.len() == quote_start || before.len() < narration.len();
    let prefix =
        before[start..].trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ':'));
    (prefix, complete_start)
}

fn preceding_dialogue_sentence(before: &str, complete_start: bool) -> Option<&str> {
    let prefix = before.strip_suffix(['.', '!'])?;
    prefix
        .rsplit_once(['.', '!', '?'])
        .map(|(_, previous)| previous)
        // An arbitrary byte-window boundary does not start a sentence.
        .or_else(|| complete_start.then_some(prefix))
}

fn preceding_dialogue_tag(before: &str, complete_start: bool) -> Option<(&str, &str)> {
    let boundary = before.rfind(['.', '!', '?'])? + 1;
    let (prior, tag) = before.split_at(boundary);
    let tag = tag.trim_start();
    let previous = preceding_dialogue_sentence(prior, complete_start)?;
    Some((previous, tag))
}

pub(crate) fn visit_dialogue_antecedents(scene_text: &str, mut visit: impl FnMut(&str)) {
    for pattern in DIALOGUE_PATTERNS {
        for_each_quote(scene_text, pattern, |quote| {
            let (before, complete_start) =
                dialogue_prefix(quote.before, quote.narration, quote.start);
            if let Some(previous) = preceding_dialogue_sentence(before, complete_start) {
                visit(previous);
            }
            if let Some((previous, tag)) = preceding_dialogue_tag(before, complete_start)
                && tag.split_whitespace().next().is_some_and(|word| {
                    ["he", "she", "they"]
                        .iter()
                        .any(|pronoun| word.eq_ignore_ascii_case(pronoun))
                })
            {
                visit(previous);
            }
        });
    }
}

fn reporting_clause(text: &str) -> &str {
    text.split(['.', '!', '?', ';']).next().unwrap_or("")
}

// These modifiers describe the delivery while leaving its attribution and
// occurrence intact. The same syntax can appear before or after the verb.
fn speech_manner_pattern() -> String {
    let manner = r"(?:abruptly|calmly|firmly|gently|loudly|quietly|sharply|softly|slowly)";
    format!(r"{manner}(?:\s+(?:and\s+)?{manner})?")
}

fn speech_tag_tail<'a>(
    tail: &'a str,
    tag: &regex::Captures<'_>,
    speaker_aliases: &[String],
) -> Option<&'a str> {
    static TO_RECIPIENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s+to\b").expect("static preposition before a recipient")
    });
    static NAMED_RECIPIENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s+\p{Lu}[\p{L}\p{M}'’-]*(?:\s+\p{Lu}[\p{L}\p{M}'’-]*)*\b")
            .expect("static named recipient pattern")
    });
    static TRAILING_MANNER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let manner = speech_manner_pattern();
        regex::Regex::new(&format!(r"(?i)^\s*(?:,\s*)?{manner}\b"))
            .expect("static trailing manner pattern")
    });
    static HEDGED_TAG_TAIL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^[\s,–—(]*(?:allegedly|apparently|maybe|perhaps|possibly|presumably|probably|
                seemingly|supposedly|in\s+(?:(?:a|the|her|his|their)\s+)?(?:dream|daydream|fantasy|flashback))\b",
        )
        .expect("static reporting hedge pattern")
    });
    let tail = if tag.name("addressed").is_some() {
        tail
    } else if let Some(recipient) = TO_RECIPIENT.find(tail).and_then(|preposition| {
        let recipient = &tail[preposition.end()..];
        NAMED_RECIPIENT.is_match(recipient).then_some(recipient)
    }) {
        recipient
    } else {
        // Ordinary postposed tags can take a lowercase adjunct. Only an
        // explicit named recipient occupies the addressed-tag position.
        return Some(tail);
    };
    let clause = reporting_clause(tail);
    let name = NAMED_RECIPIENT.find(clause)?;
    let name_text = name.as_str().trim_start();
    let leading = name.end() - name_text.len();
    let name_end = name_text
        .match_indices(char::is_whitespace)
        .map(|(offset, _)| leading + offset)
        .find(|&offset| {
            let rest = &clause[offset..];
            HEDGED_TAG_TAIL.is_match(rest)
                || TRAILING_MANNER.is_match(rest)
                || CONDITIONAL_TAIL
                    .find(rest)
                    .is_some_and(|qualifier| qualifier.start() == 0)
        })
        .unwrap_or(name.end());
    let recipient = normalize_alias(&tail[..name_end]);
    let tail = &tail[name_end..];
    let clause = reporting_clause(tail);
    let modifiers_end = TRAILING_MANNER
        .find(clause)
        .map_or(0, |matched| matched.end());
    let suffix = &tail[modifiers_end..];
    (!speaker_aliases
        .iter()
        .any(|alias| normalize_alias(alias) == recipient)
        && !suffix.trim_start().starts_with('?')
        && !HEDGED_TAG_TAIL.is_match(&clause[modifiers_end..]))
    .then_some(suffix)
}

static FUNCTION_WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?ix)^(?:at|by|for|from|in|of|on|to|under|with|beside|near|into|through|after|before|during
            |when|where|while|who|which|whose|that|his|her|its|their|my|our|your)$",
    )
    .expect("static non-predicate word pattern")
});

static PROPER_NAME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^\p{Lu}\p{Ll}+(?:\s+\p{Lu}\p{Ll}+)*$")
        .expect("static name in local narration")
});

fn is_person_role(nominal: &str) -> bool {
    static PERSON_ROLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^(?:\p{L}+(?:ist|keeper|smith)|attendant|bystander|captain|child|cook|doctor|driver|engineer|friend|guard|inspector|listener|mechanic|messenger|neighbor|nurse|officer|passenger|patient|pilot|porter|sailor|soldier|usher|visitor|watchman|witness|worker)s?$",
        )
        .expect("static person role pattern")
    });
    nominal
        .split_whitespace()
        .next_back()
        .is_some_and(|head| PERSON_ROLE.is_match(head))
}

fn is_person_observer(nominal: &str) -> bool {
    static PERSON: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:adult|boy|girl|guardian|man|men|person|people|stranger|woman|women|new\s+arrival)$")
            .expect("static human participant pattern")
    });
    is_person_role(nominal) || PERSON.is_match(nominal)
}

fn finite_clause(text: &str) -> Option<(regex::Captures<'_>, &str)> {
    static SUBJECT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?x)^\s*(?P<subject>
                (?i:i|you|he|she|it|we|they|someone|somebody)
                |(?P<name>{REPORTING_NAME_PART}(?:\s+{REPORTING_NAME_PART})*)
                |(?i:a|an|the|this|that|his|her|their)\s+(?P<nominal>\p{{L}}+(?:\s+\p{{L}}+){{0,3}})
            )$",
        ))
        .expect("static conditional subject pattern")
    });
    static PREDICATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s+(?:\p{L}+ly\s+)*(?:
                (?P<finite>am|are|is|was|were|do|does|did|have|has|had|can|could|will|would|may|might|must|shall|should
                    |became|went|grew|felt|said|spoke|heard|saw|wrote|made)\b
                |(?P<inflected>\p{L}{2,}(?:ed|s))\b
                |(?P<lexical>\p{L}+)\s+(?:a|an|the|his|her|its|their|my|our|your|me|you|him|it|us|them|no)\b
            )",
        )
        .expect("static conditional predicate pattern")
    });
    static NAMING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s+(?i:named|called)\s+\p{Lu}")
            .expect("static name attachment pattern")
    });
    let is_naming = |word: &str| {
        ["named", "called"]
            .iter()
            .any(|marker| word.eq_ignore_ascii_case(marker))
    };
    let mut fallback = None;
    let mut possible_role_modifier = false;
    for (boundary, _) in text.match_indices(char::is_whitespace) {
        let predicate = &text[boundary..];
        let Some(subject) = SUBJECT.captures(text[..boundary].trim_end()) else {
            continue;
        };
        if let Some(nominal) = subject.name("nominal") {
            let mut words = nominal.as_str().split_whitespace();
            if words.clone().any(|word| FUNCTION_WORD.is_match(word))
                || words.next_back().is_some_and(is_naming)
                || NAMING.is_match(predicate)
            {
                continue;
            }
        }
        let Some(verb) = PREDICATE.captures(predicate) else {
            continue;
        };
        // An explicit finite verb wins over a word ending in a verb-like suffix.
        // Choose the first such boundary so its auxiliary and object cannot become subject text.
        if verb.name("finite").is_some() {
            return Some((subject, predicate));
        }
        let Some(word) = verb.name("inflected").or_else(|| verb.name("lexical")) else {
            continue;
        };
        if FUNCTION_WORD.is_match(word.as_str()) {
            continue;
        }
        let nominal = subject.name("nominal");
        let has_person_head = nominal.is_some_and(|nominal| is_person_observer(nominal.as_str()));
        // A participle can appear inside a role description. Only extend an
        // incomplete nominal when a later boundary supplies a person's role.
        if fallback.is_none() || (possible_role_modifier && has_person_head) {
            possible_role_modifier = nominal.is_some()
                && !has_person_head
                && word.as_str().to_ascii_lowercase().ends_with("ed");
            fallback = Some((subject, predicate));
        }
    }
    fallback
}

fn independent_conditional_tail(
    tail: &str,
    speaker_aliases: &[String],
    context: &str,
    narration: &str,
    quote: &str,
    contrast: bool,
) -> bool {
    static OBSERVATION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(?:(?:did|does|do|had|has|have|not|\p{L}+ly)\s+)*(?:hear[sd]?|saw|sees?|seen|notice[ds]?|watch(?:ed|es)?)\b",
        )
        .expect("static observer predicate pattern")
    });
    static UTTERANCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s*(?:(?:did|does|do|had|has|have|can|could|will|would|may|might|must|shall|should
                |am|are|is|was|were|be|been|not|never|ever|indeed|in\s+fact|after\s+all|\p{{L}}+ly)\s+)*
                (?P<verb>{}|(?:add|ask|call|mutter|shout|sing|whisper|say|reply)(?:ing)?
                |snap(?:ping)?|announc(?:e|ing)|sung|speak(?:s|ing)?|spoken?
                |(?:answer|utter|mouth|repeat)(?:s|ed|ing)?|rephras(?:e|es|ed|ing))\b",
            direct_speech_verbs(),
        ))
        .expect("static utterance predicate pattern")
    });
    static PROSPECTIVE_DELIVERY: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?i)^\s*would\s+(?:only\s+)?(?:mutter|whisper|shout|repeat|rephrase)\b",
            )
            .expect("static prospective speech pattern")
        });
    static BODILY_REACTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(?:(?:did|does|do|had|has|have|not|never|\p{L}+ly)\s+)*(?:(?:blink|flinch|look|recoil|shrug|sigh|stir|turn)(?:s|ed)?|nod(?:s|ded)?|(?:grimac|smil|winc)(?:e|es|ed))\b",
        )
        .expect("static bodily reaction pattern")
    });
    static NAMED_NOMINAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?P<role>.+?)\s+(?:named|called)\s+(?P<name>.+)$")
            .expect("static explicitly named subject pattern")
    });
    let Some((condition_text, reaction_text)) = tail
        .split([')', '—', '–'])
        .next()
        .and_then(|inside| inside.split_once(','))
    else {
        return false;
    };
    // Both sides require an explicit subject and a predicate.
    let (Some((condition, condition_predicate)), Some((reaction, predicate))) =
        (finite_clause(condition_text), finite_clause(reaction_text))
    else {
        return false;
    };
    let is_alias = |text: &str| {
        speaker_aliases
            .iter()
            .any(|alias| text.eq_ignore_ascii_case(alias))
    };
    let is_participant = |name: &str| {
        is_alias(name)
            || condition
                .name("name")
                .is_some_and(|actor| actor.as_str().eq_ignore_ascii_case(name))
            || context.split(['.', '!', '?', ';', '\n']).any(|sentence| {
                finite_clause(sentence).is_some_and(|(subject, _)| {
                    subject
                        .name("name")
                        .is_some_and(|actor| actor.as_str().eq_ignore_ascii_case(name))
                })
            })
    };
    let local_description = preceding_person_descriptions(context, is_alias, is_participant)
        .last()
        .map(|(_, description)| description);
    let is_speaker = |parts: &regex::Captures<'_>, nearer_distinct_role: Option<&str>| {
        let subject = &parts["subject"];
        is_alias(subject)
            || parts.name("nominal").is_some_and(|nominal| {
                let nominal = nominal.as_str();
                if let Some(named) = NAMED_NOMINAL.captures(nominal) {
                    return is_alias(&named["name"]);
                }
                let same_role = nominal
                    .split_once(char::is_whitespace)
                    .filter(|(first, _)| first.eq_ignore_ascii_case("same"))
                    .map(|(_, rest)| rest.trim_start());
                let closer_referent = same_role
                    .zip(nearer_distinct_role)
                    .is_some_and(|(same, nearer)| same.eq_ignore_ascii_case(nearer));
                let nominal = same_role.unwrap_or(nominal);
                let determiner = subject.split_whitespace().next().unwrap_or("");
                is_alias(nominal)
                    || (!closer_referent
                        && ["the", "this", "that"]
                            .iter()
                            .any(|word| determiner.eq_ignore_ascii_case(word))
                        && local_description
                            .is_some_and(|description| nominal.eq_ignore_ascii_case(description)))
            })
    };
    let condition_nominal = condition.name("nominal").map(|nominal| nominal.as_str());
    let named_condition_role = condition_nominal
        .and_then(|nominal| NAMED_NOMINAL.captures(nominal))
        .and_then(|named| named.name("role"))
        .map(|role| role.as_str())
        .filter(|role| is_person_role(role));
    let distinct_condition_actor = !is_speaker(&condition, None)
        && (condition.name("name").is_some()
            || named_condition_role.is_some()
            || condition_nominal.is_some_and(is_person_role));
    // A condition reopening the original utterance keeps the tag in scope.
    if !distinct_condition_actor
        && UTTERANCE
            .captures(condition_predicate)
            .is_some_and(|speech| {
                let verb = speech.name("verb").expect("utterance verb");
                !has_physical_complement(
                    verb.as_str(),
                    &condition_predicate[verb.end()..],
                    context,
                    narration,
                    |actor| {
                        is_alias(actor)
                            || actor.split_once(char::is_whitespace).is_some_and(
                                |(article, role)| {
                                    article.eq_ignore_ascii_case("the")
                                        && (is_alias(role)
                                            || local_description.is_some_and(|description| {
                                                role.eq_ignore_ascii_case(description)
                                            }))
                                },
                            )
                    },
                    || has_unique_reply(context, quote, is_alias),
                )
            })
    {
        return false;
    }
    let normalized_subject = reaction["subject"].to_ascii_lowercase();
    // An adversative continuation can entertain a different, prospective
    // delivery without qualifying the finite tag on the preceding quote.
    if contrast
        && (reaction.name("name").is_some()
            || matches!(normalized_subject.as_str(), "he" | "she" | "they"))
        && PROSPECTIVE_DELIVERY.is_match(predicate)
    {
        return true;
    }
    let distinct_condition_role = if distinct_condition_actor {
        named_condition_role
            .or_else(|| {
                condition_nominal
                    .and_then(|nominal| nominal.split_once(char::is_whitespace))
                    .filter(|(first, _)| {
                        ["other", "different"]
                            .iter()
                            .any(|word| first.eq_ignore_ascii_case(word))
                    })
                    .map(|(_, role)| role.trim_start())
            })
            .or_else(|| {
                let name = condition.name("name")?.as_str();
                preceding_person_descriptions(
                    context,
                    |actor| actor.eq_ignore_ascii_case(name),
                    is_participant,
                )
                .last()
                .map(|(_, description)| description)
                .filter(|role| is_person_role(role))
            })
    } else {
        None
    };
    if is_speaker(&reaction, distinct_condition_role) {
        return false;
    }
    match normalized_subject.as_str() {
        // A deictic consequent can qualify the original utterance itself.
        "it" | "i" | "you" | "we" => false,
        pronoun @ ("he" | "she" | "they") => {
            // Recover an observer from the condition only when it establishes
            // a distinct named subject and a different observed participant.
            condition.name("name").is_some()
                && distinct_condition_actor
                && OBSERVATION
                    .find(condition_predicate)
                    .and_then(|verb| condition_predicate[verb.end()..].split_whitespace().next())
                    .is_some_and(|object| {
                        let object = object
                            .trim_matches(|ch: char| !ch.is_alphabetic())
                            .to_ascii_lowercase();
                        matches!(
                            (pronoun, object.as_str()),
                            ("he", "her" | "them")
                                | ("she", "him" | "them")
                                | ("they", "him" | "her")
                        )
                    })
        }
        // Require a participant as well as a reaction for a nominal subject.
        _ => match reaction.name("nominal") {
            Some(nominal) => {
                let nominal = nominal.as_str();
                let named = NAMED_NOMINAL.captures(nominal);
                let role = named.as_ref().map_or(nominal, |parts| {
                    parts.name("role").expect("named role").as_str()
                });
                let explicit_name = named.as_ref().and_then(|parts| parts.name("name"));
                let distinct_name = |name: &str| {
                    PROPER_NAME.is_match(name)
                        && !is_alias(name)
                        && explicit_name
                            .is_none_or(|actor| actor.as_str().eq_ignore_ascii_case(name))
                };
                // A role can name a device as well as a person. Keep its type
                // evidence with the same local name across both descriptions.
                let role_bound_to_device =
                    preceding_person_descriptions(context, distinct_name, is_participant)
                        .filter(|(_, description)| description.eq_ignore_ascii_case(role))
                        .map(|(name, _)| has_device_evidence(context, name))
                        .reduce(|known, current| known || current);
                let named_device =
                    explicit_name.is_some_and(|actor| has_device_evidence(context, actor.as_str()));
                !named_device
                    && role_bound_to_device != Some(true)
                    && ((OBSERVATION.is_match(predicate)
                        && (is_person_observer(role) || role_bound_to_device == Some(false)))
                        || (is_person_role(role) && BODILY_REACTION.is_match(predicate)))
            }
            None => reaction
                .name("name")
                .is_some_and(|name| !has_device_evidence(context, name.as_str())),
        },
    }
}

fn has_device_evidence(context: &str, name: &str) -> bool {
    static DEVICE_STATEMENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s*(?P<subject>\p{L}+(?:\s+\p{L}+){0,3}?)\s+(?:
                (?:is|was)\s+(?:a|an|the)\s+(?P<modifiers>(?:[\p{L}-]+\s+){0,3})
                (?P<head>apparatus|camera|device|equipment|machine|recorder)
                (?:\s*$|\s*,|\s+(?:[\p{L}-]+ing\s+)?
                    (?:above|at|behind|below|beside|by|from|in|near|on|over|under|with|which|that)\b)
                |(?:(?:has|had)\s+no\s+power|(?:runs?|ran)\s+on\s+(?:(?:a|the)\s+)?batter(?:y|ies))\b
            )",
        )
        .expect("static equipment descriptions and power evidence")
    });
    static ELECTRONIC_MODIFIER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)^(?:analog(?:ue)?|digital|electronic|battery-powered)$")
                .expect("static equipment modifier")
        });
    static HUMAN_COURT_WORK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s*(?:he|she|the\s+(?:man|woman|person))\s+.*\b(?:takes?|taking|took|taken)\s+testimony\b",
        )
        .expect("static human court work")
    });
    let mut recorder = false;
    let mut power = false;
    let mut previous_subject_matches = false;
    let mut sentences = context.split(['.', '!', '?', ';', '\n']).peekable();
    while let Some(sentence) = sentences.next() {
        let Some(evidence) = DEVICE_STATEMENT.captures(sentence) else {
            previous_subject_matches = false;
            continue;
        };
        let subject = &evidence["subject"];
        previous_subject_matches = subject.eq_ignore_ascii_case(name)
            || (previous_subject_matches && subject.eq_ignore_ascii_case("it"));
        if previous_subject_matches {
            if let Some(head) = evidence.name("head") {
                if evidence["modifiers"].split_whitespace().any(|word| {
                    FUNCTION_WORD.is_match(word)
                        || ["a", "an", "the"]
                            .iter()
                            .any(|article| word.eq_ignore_ascii_case(article))
                }) {
                    continue;
                }
                // The head distinguishes a camera from a camera operator.
                if !head.as_str().eq_ignore_ascii_case("recorder") {
                    return true;
                }
                let mut modifiers = evidence["modifiers"].split_whitespace();
                // In a court role, a medium can qualify a person's work.
                if modifiers
                    .clone()
                    .next_back()
                    .is_some_and(|role| role.eq_ignore_ascii_case("court"))
                    && sentences
                        .peek()
                        .is_some_and(|next| HUMAN_COURT_WORK.is_match(next))
                {
                    continue;
                }
                if modifiers.any(|word| ELECTRONIC_MODIFIER.is_match(word)) {
                    return true;
                }
                recorder = true;
            } else {
                power = true;
            }
        }
    }
    recorder && power
}

// The object can establish a physical sense of an otherwise ambiguous verb.
fn has_physical_complement(
    verb: &str,
    complement: &str,
    context: &str,
    narration: &str,
    is_speaker: impl Fn(&str) -> bool,
    has_unique_reply: impl Fn() -> bool,
) -> bool {
    static OBJECT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s+(?:a|an|the|his|her|their|its|my|our|your|this|that)\s+
                (?P<nominal>[\p{L}-]+(?:\s+[\p{L}-]+){0,3}?)
                (?:\s*$|\s+(?:again|once|twice|after|at|before|by|during|for|from|in|into|on|through|using|while|with|without|\p{L}+ly)\b)",
        )
        .expect("static direct object pattern")
    });
    static EMBEDDED_EVENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\b(?:at|after|before|during|on|upon|with)\s+(?:a|an|the)\s+[\p{L}-]+\s+of\s+
                (?:him|her|them|me|us|you|his|their|my|our|your
                    |(?-i:\p{Lu}\p{L}*(?:\s+\p{Lu}\p{L}*)*)(?:['’]s)?
                    |(?P<nominal>(?:a|an|the)\s+[\p{L}-]+(?:\s+[\p{L}-]+){0,2}?))
                \s+(?P<activity>\p{L}+ing)\b",
        )
        .expect("static event adjunct with its own subject")
    });
    static RESUMPTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\band\s+did\s+so\b")
            .expect("static explicit resumption of the governing action")
    });
    static DELIVERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)\b(?:by\s+{DELIVERY_MANNER}(?P<means>\p{{L}}+ing)\b
                |(?P<content>with|using)\b|(?P<channel>into|through)\b
                |(?P<voiced>aloud|out\s+loud)\b|(?:while|without)\b)",
        ))
        .expect("static delivery attachment pattern")
    });
    static CONCURRENT_SPEECH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?i)\bwhile\s+{DELIVERY_MANNER}(?:{SPEECH_GERUND}|repeating)\s+{DELIVERY_MANNER}",
        ))
        .expect("static concurrent speech pattern")
    });
    static NAMED_RECIPIENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\s+(?i:to|for)\s+(\p{Lu}\p{L}*(?:\s+\p{Lu}\p{L}*)*)(?:\s+\p{L}+ly)*\s*$",
        )
        .expect("static named recipient")
    });
    static SPOKEN_MEANS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(r"(?i)^(?:{SPEECH_GERUND})$"))
            .expect("static spoken means pattern")
    });
    static SPOKEN_CHANNEL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s+(?:[\p{{L}}-]+\s+){{0,3}}(?:{})\b
                (?:\s*$|\s+(?:again|once|twice|at|by|for|from|in|on|with|without|\p{{L}}+ly)\b)",
            SPEECH_CHANNELS.join("|"),
        ))
        .expect("static spoken channel pattern")
    });
    static SILENT_DELIVERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\bwithout\s+(?:speaking|saying\s+anything)\s*$")
            .expect("static silent delivery pattern")
    });
    let verb = verb.to_ascii_lowercase();
    let physical_heads: &[&str] = if verb.starts_with("answer") {
        &["door", "doorbell"]
    } else if verb.starts_with("repeat") {
        &["gesture", "maneuver", "motion", "movement", "step"]
    } else {
        return false;
    };
    OBJECT
        .captures(complement)
        .and_then(|parts| parts.name("nominal"))
        .is_some_and(|nominal| {
            nominal
                .as_str()
                .split_whitespace()
                .next_back()
                .is_some_and(|head| {
                    physical_heads
                        .iter()
                        .any(|physical| head.eq_ignore_ascii_case(physical))
                })
                && {
                    let adjuncts = &complement[nominal.end()..];
                    // Search only attachments governed by the outer verb. A
                    // finite pro-verb can resume it after the embedded gerund.
                    let (before_event, resumed) =
                        EMBEDDED_EVENT
                            .captures(adjuncts)
                            .map_or((adjuncts, None), |event| {
                                let nested = event.get(0).expect("embedded event");
                                let rest = &adjuncts[nested.end()..];
                                let resumed = RESUMPTION
                                    .find(rest)
                                    .map(|resume| &rest[resume.end()..])
                                    .or_else(|| {
                                        let actor = event.name("nominal")?.as_str();
                                        let next = rest.trim_start();
                                        let immediate_delivery =
                                            DELIVERY.captures(next).is_some_and(|cue| {
                                                cue.get(0)
                                                    .is_some_and(|matched| matched.start() == 0)
                                                    && (cue.name("means").is_some()
                                                        || cue.name("content").is_some()
                                                        || cue.name("channel").is_some())
                                            });
                                        let immediately_follows_sound = immediate_delivery
                                            || CONCURRENT_SPEECH
                                                .find(next)
                                                .is_some_and(|speech| speech.start() == 0);
                                        // An address to the tagged speaker cannot
                                        // be that speaker's own delivery.
                                        let speaker_is_recipient = NAMED_RECIPIENT
                                            .captures(next)
                                            .is_some_and(|recipient| is_speaker(&recipient[1]));
                                        let plausible_embedded_speaker =
                                            (is_person_observer(actor)
                                                || actor
                                                    .split_whitespace()
                                                    .next_back()
                                                    .is_some_and(|head| {
                                                        SPEECH_CHANNELS.iter().any(|channel| {
                                                            head.eq_ignore_ascii_case(channel)
                                                        })
                                                    }))
                                                && !is_speaker(actor);
                                        (immediately_follows_sound
                                            && !speaker_is_recipient
                                            && if plausible_embedded_speaker {
                                                has_explicit_outer_delivery(
                                                    narration,
                                                    actor,
                                                    &event["activity"],
                                                    next,
                                                    &is_speaker,
                                                )
                                            } else {
                                                context.split(['.', '!', '?', ';', '\n']).any(
                                                    |sentence| {
                                                        narrated_sound(
                                                            sentence,
                                                            actor,
                                                            &event["activity"],
                                                        )
                                                    },
                                                )
                                            })
                                        .then_some(rest)
                                    });
                                (&adjuncts[..nested.start()], resumed)
                            });
                    !std::iter::once(before_event).chain(resumed).any(|outer| {
                        let direct_speech = DELIVERY.captures(outer).is_some_and(|cue| {
                            let rest = &outer[cue.get(0).expect("delivery attachment").end()..];
                            cue.name("means")
                                .is_some_and(|means| SPOKEN_MEANS.is_match(means.as_str()))
                                || (cue.name("content").is_some()
                                    && spoken_content(rest, false, || false))
                                || (cue.name("channel").is_some()
                                    && SPOKEN_CHANNEL.is_match(rest)
                                    && !SILENT_DELIVERY.is_match(outer))
                                || cue.name("voiced").is_some()
                        });
                        direct_speech
                            || CONCURRENT_SPEECH.find_iter(outer).any(|speech| {
                                spoken_content(&outer[speech.end()..], true, &has_unique_reply)
                            })
                    })
                }
        })
}

// A separately narrated intransitive sound completes the timing adjunct.
fn narrated_sound(sentence: &str, actor: &str, activity: &str) -> bool {
    static SOUND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s*(?:(?:can|could|will|would|did)\s+)*(click(?:s|ed|ing)?|tick(?:s|ed|ing)?|ring(?:s|ing)?|rang)\b")
            .expect("static sound verb")
    });
    static INTRANSITIVE_END: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:\s+\p{L}+ly){0,2}(?:\s*$|\s+(?:after|as|at|before|during|from|in|when|while)\b)")
            .expect("static intransitive sound boundary")
    });
    let sound_stem = |word: &str| {
        let word = word.to_ascii_lowercase();
        if matches!(word.as_str(), "ring" | "rang") {
            return "ring".to_owned();
        }
        word.strip_suffix("ing")
            .or_else(|| word.strip_suffix("ed"))
            .or_else(|| word.strip_suffix('s'))
            .unwrap_or(&word)
            .to_owned()
    };
    finite_clause(sentence).is_some_and(|(subject, predicate)| {
        subject["subject"].eq_ignore_ascii_case(actor)
            && SOUND.captures(predicate).is_some_and(|sound| {
                let end = sound.get(0).expect("sound verb").end();
                INTRANSITIVE_END.is_match(&predicate[end..])
                    && sound_stem(&sound[1]) == sound_stem(activity)
            })
    })
}

// A plausible embedded speaker remains independent unless the narration
// both disables their delivery and assigns the referenced words to the tag.
fn has_explicit_outer_delivery(
    narration: &str,
    embedded_actor: &str,
    activity: &str,
    adjunct: &str,
    is_speaker: impl Fn(&str) -> bool,
) -> bool {
    const WORDS: &str = r"(?:the|these|those)\s+(?:(?:agreed|exact|same)\s+){0,2}words\b";
    static ATTACHED_WORDS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?i)^(?:by|while)\s+{DELIVERY_MANNER}(?:{SPEECH_GERUND})\s+{WORDS}"
        ))
        .expect("static delivery with a definite words reference")
    });
    static NARRATIVE_SENTENCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"“[^”]*”|"[^"]*"|[^.!?;\n"“”]+"#)
            .expect("static narration and quoted speech segments")
    });
    static SILENCED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s*(?:(?:is|was|had\s+been|has\s+been)\s+(?:gagged|muted|silenced|unable\s+to\s+speak)
              |(?:cannot|can\s+not|could\s+not|can['’]t|couldn['’]t)\s+speak)\s*$",
        )
        .expect("static explicit loss of speech")
    });
    static DISABLED_SPEAKER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s+speaker\s+(?:is|was|had\s+been|has\s+been)\s+(?:broken|disabled|disconnected|removed)\s*$",
        )
        .expect("static unavailable speech component")
    });
    static STATED_DELIVERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s*(?:
                 (?:(?:must|should|had\s+to|was\s+to)\s+)?
                     (?:say|says|said|speak|speaks|spoke|utter(?:s|ed)?)\s+
                 |(?:open|answer)(?:s|ed)?\s+(?:a|an|the|that|this)\s+door(?:bell)?\s+
                     by\s+{DELIVERY_MANNER}(?:{SPEECH_GERUND})\s+
               ){WORDS}",
        ))
        .expect("static stated delivery by a grammatical subject")
    });
    static RECOVERY_OPENING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:once\s+)?(?:(?P<device>fixed|repaired)|freed)\s*,\s*")
            .expect("static recovery opening")
    });
    static RESUMED_DELIVERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?ix)^\s*(?:now\s+)?(?:says?|said|speaks?|spoke|repeat(?:s|ed)?|utter(?:s|ed)?)\s+
              (?:{WORDS}|them\b)"
        ))
        .expect("static resumed delivery by a grammatical subject")
    });
    static QUOTED_DELIVERY_TAG: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(&format!(
                r"(?ix)^\s*,?\s*(?P<actor>\p{{L}}+(?:\s+\p{{L}}+){{0,3}}?)\s+
                (?:said|says|whispered|muttered|replied)\s+
                (?:(?:to|for)\s+(?-i:\p{{Lu}}\p{{L}}*(?:\s+\p{{Lu}}\p{{L}}*)*))?\s*,?\s*
                (?:using|with)\s+{WORDS}",
            ))
            .expect("static reporting tag establishing the quoted wording")
        });
    if !ATTACHED_WORDS.is_match(adjunct) {
        return false;
    }
    let mut previous_embedded_actor = false;
    let mut complete_sound = false;
    let mut embedded_unavailable = false;
    let mut embedded_delivers = false;
    let mut speaker_delivers = false;
    let mut recoverable_component = false;
    let mut previous_quote_end = None;
    for segment in NARRATIVE_SENTENCE.find_iter(narration) {
        let sentence = segment.as_str().trim();
        if sentence.starts_with(['"', '“']) {
            previous_quote_end = Some(segment.end());
            previous_embedded_actor = false;
            recoverable_component = false;
            continue;
        }
        if previous_quote_end.take() == Some(segment.start()) {
            if let Some(tag) = QUOTED_DELIVERY_TAG.captures(sentence) {
                speaker_delivers |= is_speaker(&tag["actor"]);
                embedded_delivers |= tag["actor"].eq_ignore_ascii_case(embedded_actor);
            }
            continue;
        }
        complete_sound |= narrated_sound(sentence, embedded_actor, activity);
        let recovery = RECOVERY_OPENING.captures(sentence);
        let sentence = recovery.as_ref().map_or(sentence, |opening| {
            &sentence[opening.get(0).expect("recovery opening").end()..]
        });
        let (first, rest) = sentence
            .find(char::is_whitespace)
            .map_or((sentence, ""), |boundary| sentence.split_at(boundary));
        let named_rest = sentence
            .split_at_checked(embedded_actor.len())
            .filter(|(name, _)| name.eq_ignore_ascii_case(embedded_actor))
            .map(|(_, rest)| rest);
        let component = named_rest
            .and_then(|rest| rest.strip_prefix("'s").or_else(|| rest.strip_prefix("’s")))
            .or_else(|| {
                (previous_embedded_actor && first.eq_ignore_ascii_case("its")).then_some(rest)
            });
        let disabled_component = component.is_some_and(|rest| DISABLED_SPEAKER.is_match(rest));
        embedded_unavailable |= disabled_component;
        // A repaired "it" can resume the device thread across the tagged
        // speaker's delivery of the words, with no other intervening subject.
        let recovered_device = recoverable_component
            && recovery.is_some_and(|opening| opening.name("device").is_some())
            && first.eq_ignore_ascii_case("it");
        let predicate = named_rest
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .or_else(|| {
                (recovered_device
                    || (previous_embedded_actor
                        && ["he", "she", "they", "it"]
                            .iter()
                            .any(|pronoun| first.eq_ignore_ascii_case(pronoun))))
                .then_some(rest)
            });
        previous_embedded_actor = predicate.is_some();
        embedded_unavailable |= predicate.is_some_and(|rest| SILENCED.is_match(rest));
        embedded_delivers |= predicate.is_some_and(|rest| {
            STATED_DELIVERY.is_match(rest) || (speaker_delivers && RESUMED_DELIVERY.is_match(rest))
        });
        let tagged_delivery = finite_clause(sentence).is_some_and(|(subject, predicate)| {
            is_speaker(&subject["subject"]) && STATED_DELIVERY.is_match(predicate)
        });
        speaker_delivers |= tagged_delivery;
        recoverable_component = disabled_component || (recoverable_component && tagged_delivery);
    }
    complete_sound && embedded_unavailable && speaker_delivers && !embedded_delivers
}

const SPEECH_CHANNELS: &[&str] = &["intercom", "loudspeaker", "microphone", "mouthpiece"];
const DELIVERY_MANNER: &str = r"(?:(?:\p{L}+ly|aloud|out\s+loud)\s+)*";
const SPEECH_GERUND: &str = r"saying|speaking|whispering|muttering|uttering|replying";

fn has_unique_reply(context: &str, quote: &str, is_speaker: impl Fn(&str) -> bool) -> bool {
    static REPLY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\brepl(?:y|ies)\b").expect("static reply reference pattern")
    });
    static INTRODUCTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^(?P<actor>\p{L}+(?:\s+\p{L}+){0,2}?)\s+
                (?:(?:had|has|have|already)\s+)*
                (?:memori[sz]ed|practi[cs]ed|prepared|rehearsed)\s+
                (?:(?:a|one)(?:\s+single)?)$",
        )
        .expect("static introduction of one reply")
    });
    static STATED_CONTENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i):\s+|,\s+(?P<apposition>namely)\s+(?:(?P<that>that)\s+)?")
            .expect("static introduction of stated reply content")
    });
    static CLAUSAL_SUBJECT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:a|an|the|he|she|they|it|i|we|you)\s+\p{L}+")
            .expect("static subject after a content complementizer")
    });
    static RECIPIENT_ADJUNCT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s+(?:for|to)\s+(?P<recipient>\p{L}.*)$")
            .expect("static reply recipient adjunct")
    });
    static RECIPIENT_DESCRIPTION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)^(?:a|an|the|his|her|their|my|our|your)\s+")
                .expect("static apposed person description")
        });
    static DESCRIPTION_ATTACHMENT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)\s+(?:at|by|from|in|of|on|near|under|with|who|which|that)\b")
                .expect("static apposed description attachment")
        });
    static RECIPIENT_ROLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^(?:aunt|brother|cousin|daughter|father|guest|mother|parent|sibling|sister|son|uncle)$",
        )
        .expect("static recipient relationship nouns")
    });
    let describes_person = |phrase: &str| {
        PROPER_NAME.is_match(phrase)
            || RECIPIENT_DESCRIPTION
                .find(phrase)
                .is_some_and(|description| {
                    let nominal = &phrase[description.end()..];
                    let head_phrase = DESCRIPTION_ATTACHMENT
                        .split(nominal)
                        .next()
                        .unwrap_or(nominal);
                    is_person_observer(head_phrase)
                        || head_phrase
                            .split_whitespace()
                            .next_back()
                            .is_some_and(|head| RECIPIENT_ROLE.is_match(head))
                })
    };
    let mut mentions = REPLY.find_iter(context);
    let Some(reply) = mentions.next() else {
        return false;
    };
    mentions.next().is_none()
        && reply.as_str().eq_ignore_ascii_case("reply")
        && INTRODUCTION
            .captures(
                context[..reply.start()]
                    .rsplit(['.', '!', '?', ';', '\n'])
                    .next()
                    .unwrap_or("")
                    .trim(),
            )
            .is_some_and(|parts| is_speaker(&parts["actor"]))
        && context[reply.end()..]
            .split(['.', '!', '?', ';', '\n'])
            .next()
            .and_then(|introduction| {
                STATED_CONTENT
                    .captures_iter(introduction)
                    .find_map(|delimiter| {
                        let marker = delimiter.get(0).expect("stated content delimiter");
                        let stated_words = introduction[marker.end()..].trim();
                        // A recipient adjunct can be renamed with another name
                        // or person description. Other appositions can state
                        // the reply as either a clause or a fragment.
                        let renames_recipient = delimiter.name("apposition").is_some()
                            && RECIPIENT_ADJUNCT
                                .captures(&introduction[..marker.start()])
                                .is_some_and(|adjunct| {
                                    describes_person(adjunct["recipient"].trim_end())
                                })
                            && delimiter
                                .name("that")
                                .is_none_or(|_| !CLAUSAL_SUBJECT.is_match(stated_words))
                            && finite_clause(stated_words).is_none()
                            && describes_person(stated_words);
                        (!renames_recipient).then_some(stated_words)
                    })
            })
            .is_none_or(|stated_words| same_reply_words(stated_words, quote))
}

fn same_reply_words(stated: &str, quote: &str) -> bool {
    fn words(text: &str) -> impl Iterator<Item = String> {
        text.split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(|word| match word.to_lowercase().as_str() {
                "am" | "is" | "are" | "was" | "were" => "be".to_owned(),
                "lie" | "lies" | "lay" | "lain" => "lie".to_owned(),
                other => other.to_owned(),
            })
    }
    words(stated).eq(words(quote))
}

fn spoken_content(text: &str, concurrent: bool, has_unique_reply: impl FnOnce() -> bool) -> bool {
    static CONTENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s*(?:(?P<deictic>this|that|these|those)\s+|(?P<definite>the)\s+|(?:a|an|his|her|their|my|our|your)\s+)?
                (?P<modifier>(?:(?:same|exact|identical|very|own|spoken|whispered)\s+){1,2})?
                (?P<head>words?|phrase|reply|utterance|line)\b",
        )
        .expect("static utterance reference pattern")
    });
    static RELATIVE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^\s+(?:(?:that|which)\s+)?(?:he|she|they|i|we|you)(?:['’](?:d|ve|s))?\s+
                (?:(?:had|has|have|just|already)\s+)*(?:rehearsed|recited|said|spoke|whispered)\b",
        )
        .expect("static utterance relative clause pattern")
    });
    static COMPLEMENT_END: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^(?:\s+(?:\p{L}+ly|aloud|out\s+loud))*(?:
                \s*$
                |\s+(?:at|into|through|again|once|twice)\b
                |\s+(?:to|for)\s+(?:a|an|the|each|every|my|your|his|her|its|our|their|him|me|us|them
                    |(?-i:\p{Lu})\p{L}*|\p{L}+s)\b
            )",
        )
        .expect("static utterance reference boundary")
    });
    static TIME_ADVERB: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s+(?:earlier|later|today|tomorrow|tonight|yesterday|(?:last|this|next)\s+(?:morning|afternoon|evening|night))\b")
            .expect("static temporal adverb boundary")
    });
    let Some(content) = CONTENT.captures(text) else {
        return false;
    };
    let rest = &text[content.get(0).expect("utterance reference").end()..];
    let relative = RELATIVE.find(rest);
    // The relative must describe what was spoken. A new predicate after "said"
    // or a practiced action after "rehearsed" gives "line" a different role.
    (relative.is_some() || !content["head"].eq_ignore_ascii_case("line"))
        && (!concurrent
            || relative.is_some()
            || content.name("deictic").is_some()
            || content.name("modifier").is_some()
            || (content.name("definite").is_some()
                && content["head"].eq_ignore_ascii_case("reply")
                && has_unique_reply()))
        && {
            let rest = relative.map_or(rest, |clause| {
                let end = &rest[clause.end()..];
                TIME_ADVERB.find(end).map_or(end, |time| &end[time.end()..])
            });
            COMPLEMENT_END.is_match(rest)
        }
}

// Look for a role assigned to the named person in the nearest narration.
fn preceding_person_descriptions<'a>(
    context: &'a str,
    is_name: impl Fn(&str) -> bool + 'a,
    is_participant: impl Fn(&str) -> bool + 'a,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    static COORDINATION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i),\s+(?:and|but|while|whereas)\s+")
            .expect("static coordinated narration boundary")
    });
    static ROLE_BINDING: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\s+(?:(?P<copula>is|was)(?:\s+also)?|work(?:s|ed)?\s+as)\s+")
            .expect("static role identity pattern")
    });
    static DESCRIPTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:a|an|the)\s+(?:only\s+)?")
            .expect("static person description opening")
    });
    static ATTACHMENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\s+(?:at|by|from|in|of|on|with|\p{L}+ed\s+to)\s+")
            .expect("static person description attachment")
    });
    static ROLE_SUPPLEMENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\s+(?:with|where|who|which|whose)\b")
            .expect("static role supplement boundary")
    });
    static REPRESENTED_NOUN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\s+(?:in|within)\s+(?:a|an|the|this|that|his|her|their|my|our|your)\s+
                (?:[\p{L}-]+\s+){0,2}?(?:daydreams?|dreams?|fables?|films?|movies?|novels?|plays?|scripts?|stor(?:y|ies)|visions?)\b",
        )
        .expect("static represented setting head")
    });
    static FRAME_ATTACHMENT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^\s+(?:about|by|from|of|that|where|which|with)\s+\p{L}+")
            .expect("static represented setting attachment")
    });
    static OBJECT_RELATIVE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^\s+(?P<actor>(?i:he|she|they|i|we|you)|\p{Lu}\p{L}*(?:\s+\p{Lu}\p{L}*)*)\s+
                (?P<predicate>\p{Ll}\p{L}*)(?:\s*$|\s+(?i:at|before|for|in|on|today|yesterday)\b)",
        )
        .expect("static object relative with a local subject")
    });
    let sentence = context
        .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '.' | '!' | '?'))
        .rsplit(['.', '!', '?', ';', '\n'])
        .next()
        .unwrap_or("")
        .trim();
    COORDINATION.split(sentence).filter_map(move |clause| {
        let (name, description) = if let Some((name, rest)) = clause.split_once(',')
            && is_name(name.trim())
        {
            (name.trim(), rest.split_once(',')?.0.trim())
        } else {
            let binding = ROLE_BINDING.captures(clause)?;
            let verb = binding.get(0)?;
            let left = &clause[..verb.start()];
            let right = &clause[verb.end()..];
            if is_name(left) {
                (left, right)
            } else if binding.name("copula").is_some() && is_name(right) {
                (right, left)
            } else {
                return None;
            }
        };
        let nominal = &description[DESCRIPTION.find(description)?.end()..];
        // A work can qualify a role, even after a location. Require its
        // noun phrase to end there or continue as a modifier or finite clause.
        let role_frame = ROLE_SUPPLEMENT
            .find(nominal)
            .map_or(nominal, |supplement| &nominal[..supplement.start()]);
        if REPRESENTED_NOUN.find_iter(role_frame).any(|work| {
            let rest = &role_frame[work.end()..];
            rest.trim().is_empty()
                || FRAME_ATTACHMENT.is_match(rest)
                || finite_clause(rest).is_some()
                || OBJECT_RELATIVE.captures(rest).is_some_and(|relative| {
                    let actor = &relative["actor"];
                    !FUNCTION_WORD.is_match(&relative["predicate"])
                        && (["he", "she", "they", "i", "we", "you"]
                            .iter()
                            .any(|pronoun| actor.eq_ignore_ascii_case(pronoun))
                            || is_participant(actor))
                })
        }) {
            return None;
        }
        ATTACHMENT.split(nominal).next().map(|role| (name, role))
    })
}

fn direct_speech_verbs() -> String {
    SPEECH_VERBS
        .iter()
        .copied()
        .chain([
            "says",
            "asks",
            "replies",
            "mutters",
            "whispers",
            "shouts",
            "snaps",
            "adds",
            "calls",
            "sang",
            "sings",
            "announced",
            "announces",
        ])
        .collect::<Vec<_>>()
        .join("|")
}

const ADDRESSED_SPEECH_VERBS: &str = concat!(
    r"advis(?:ed|es)|assur(?:ed|es)|inform(?:ed|s)|instruct(?:ed|s)|",
    r"remind(?:ed|s)|tells|told|urg(?:ed|es)|warn(?:ed|s)",
);

const SPEECH_VERBS: &[&str] = &[
    "said",
    "asked",
    "replied",
    "muttered",
    "whispered",
    "shouted",
    "snapped",
    "added",
    "called",
];

fn loose_speech_tag(aliases: &[String], before: &str, after: &str) -> bool {
    let before = before.to_ascii_lowercase();
    let after = after.to_ascii_lowercase();
    aliases.iter().any(|alias| {
        let alias = alias.to_ascii_lowercase();
        SPEECH_VERBS.iter().any(|verb| {
            window_has_alias_verb_pair(&before, &alias, verb)
                || window_has_alias_verb_pair(&after, &alias, verb)
        })
    })
}

fn collect_attributed_ranges(
    scene_text: &str,
    quote_pattern: &str,
    out: &mut Vec<TextByteRange>,
    attributed: impl Fn(&str, &str, &str, &str, usize) -> bool,
) {
    for_each_quote(scene_text, quote_pattern, |quote| {
        if attributed(
            quote.before,
            quote.after,
            quote.text,
            quote.narration,
            quote.start,
        ) {
            out.push(quote.range);
        }
    });
}

struct QuoteWindow<'a> {
    before: &'a str,
    after: &'a str,
    text: &'a str,
    narration: &'a str,
    start: usize,
    end: usize,
    range: TextByteRange,
}

fn for_each_quote(scene_text: &str, quote_pattern: &str, mut visit: impl FnMut(QuoteWindow<'_>)) {
    let Some(quote_re) = regex::Regex::new(quote_pattern).ok() else {
        return;
    };
    for caps in quote_re.captures_iter(scene_text) {
        let (Some(full_match), Some(inner_quote)) = (caps.get(0), caps.get(1)) else {
            continue;
        };
        let (before, after, narration) =
            quote_tag_windows(scene_text, full_match.start(), full_match.end());
        visit(QuoteWindow {
            before,
            after,
            text: inner_quote.as_str(),
            narration,
            start: full_match.start(),
            end: full_match.end(),
            range: TextByteRange {
                start: inner_quote.start(),
                end: inner_quote.end(),
            },
        });
    }
}

fn quote_tag_windows(
    scene_text: &str,
    full_quote_start: usize,
    full_quote_end: usize,
) -> (&str, &str, &str) {
    // Clip the attribution windows so they cannot reach into adjacent
    // quotes. Without this, a later "<NAME> replied" attached to a
    // different quote could wrongly attribute this quote — e.g. given
    // `"<A swears>" Sam said. "<B replies>" CLAUDIA replied.`, the after
    // window for the first quote contains "CLAUDIA replied", which would
    // otherwise attribute Sam's line to CLAUDIA. The full_quote_start /
    // full_quote_end positions include the surrounding quote characters
    // so we don't mistake this very quote's opening or closing mark for an
    // adjacent quote.
    let before_start = ceil_char_boundary(scene_text, full_quote_start.saturating_sub(140));
    let after_end = floor_char_boundary(scene_text, full_quote_end.saturating_add(140));
    let narration = &scene_text[before_start..full_quote_start];
    let before = narration.rsplit(['"', '“', '”']).next().unwrap_or("");
    let after = scene_text[full_quote_end..after_end]
        .split(['"', '“', '”'])
        .next()
        .unwrap_or("");
    (before, after, narration)
}

fn window_has_alias_verb_pair(window: &str, alias: &str, verb: &str) -> bool {
    let alias_hits = window.match_indices(alias).collect::<Vec<_>>();
    let verb_hits = window.match_indices(verb).collect::<Vec<_>>();
    for (alias_pos, _) in &alias_hits {
        for (verb_pos, _) in &verb_hits {
            let (left_end, right_start) = if alias_pos <= verb_pos {
                (alias_pos + alias.len(), *verb_pos)
            } else {
                (verb_pos + verb.len(), *alias_pos)
            };
            let gap = right_start.saturating_sub(left_end);
            if gap > 32 {
                continue;
            }
            let between = &window[left_end..right_start];
            if !between.contains('.') && !between.contains('!') && !between.contains('?') {
                return true;
            }
        }
    }
    false
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn character_aliases(name: &str) -> Vec<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut aliases = vec![trimmed.to_string()];
    if let Some(last) = trimmed.split_whitespace().last()
        && last.len() >= 3
        && !aliases
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(last))
    {
        aliases.push(last.to_string());
    }
    aliases
}

fn contains_alias(text: &str, alias: &str) -> bool {
    let escaped = regex::escape(alias);
    regex::RegexBuilder::new(&format!(r"(?i)\b{escaped}\b"))
        .size_limit(1 << 16)
        .build()
        .is_ok_and(|re| re.is_match(text))
}

fn build_case_insensitive_literal_regex(phrase: &str) -> Option<regex::Regex> {
    regex::RegexBuilder::new(&regex::escape(phrase))
        .case_insensitive(true)
        .size_limit(1 << 16)
        .build()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_colon_attribution_borrows_narration_after_a_hard_paragraph_break() {
        let prior = "Perhaps Noor said \"Wait!\"";
        let intro = "Nara Vale told Noor:";
        let quote = "Lock the north gate.";
        let prose = format!("{prior}\u{2029}{intro}\r\n\r\n“{quote}”");
        let intro_start = prior.len() + '\u{2029}'.len_utf8();
        let expected = &prose[intro_start..intro_start + intro.len()];
        let ranges = directly_attributed_dialogue_ranges(
            &prose,
            &["Nara Vale".to_owned()],
            |_| false,
            |_, frame| {
                let frame = frame.expect("named colon introduction has a reporting frame");
                assert_eq!(frame, expected);
                assert!(std::ptr::eq(frame, expected), "local narration was copied");
                true
            },
        );
        assert_eq!(ranges.len(), 1);
        assert_eq!(&prose[ranges[0].start..ranges[0].end], quote);
    }

    #[test]
    fn named_colon_attribution_reuses_local_narration_for_quote_rich_layouts() {
        let quote = "The north gate is open.";
        let tag = "Nara Vale told Noor:";
        let embedded = "After Noor read “North Gate”, ";
        for (lead, gap) in [("", "\n\n"), (embedded, "\n\n"), (embedded, "\n")] {
            let line = format!("{lead}{tag} \"{quote}\"{gap}");
            let prose = line.repeat(24);
            let narration_base = std::cell::OnceCell::new();
            let ranges = directly_attributed_dialogue_ranges(
                &prose,
                &["Nara Vale".to_owned()],
                |_| false,
                |quote_start, frame| {
                    let frame = frame.expect("named colon introduction has a reporting frame");
                    assert!(
                        frame.trim_start().starts_with(if lead.is_empty() {
                            tag
                        } else {
                            "After Noor read "
                        }),
                        "{frame:?}"
                    );
                    assert!(frame.ends_with(tag), "{frame:?}");
                    assert!(
                        frame.len() < line.len(),
                        "earlier reports entered {frame:?}"
                    );
                    let offset = quote_start - 1 - frame.len();
                    let base = frame.as_ptr() as usize - offset;
                    assert_eq!(
                        *narration_base.get_or_init(|| base),
                        base,
                        "context was copied again for byte {quote_start}"
                    );
                    true
                },
            );
            assert_eq!(ranges.len(), 24);
            assert!(
                ranges
                    .iter()
                    .all(|span| &prose[span.start..span.end] == quote)
            );
        }
    }

    fn assert_disclosure_tail(tail: &str, attributed: bool) {
        assert_disclosure_after("Ilya checked the lock. ", tail, attributed);
    }

    fn assert_disclosure_after(context: &str, tail: &str, attributed: bool) {
        assert_disclosure_after_with_prior(context, tail, attributed, &[]);
    }

    fn assert_disclosure_after_with_prior(
        context: &str,
        tail: &str,
        attributed: bool,
        prior_quotes: &[&str],
    ) {
        let aliases = [
            "Nara Vale".to_string(),
            "Nara".to_string(),
            "Rook".to_string(),
        ];
        for (opening, closing) in [("\"", "\""), ("“", "”")] {
            for (separator, end) in [("—", "."), (" (", ")."), (", ", ".")] {
                let quote = "The ledger is under the stair,";
                let prose = format!(
                    "{context}{opening}{quote}{closing} Nara quietly said{separator}{tail}{end}"
                );
                let ranges =
                    directly_attributed_dialogue_ranges(&prose, &aliases, |_| false, |_, _| true);
                let excerpts: Vec<_> = ranges
                    .iter()
                    .map(|range| &prose[range.start..range.end])
                    .collect();
                let expected: Vec<_> = prior_quotes
                    .iter()
                    .copied()
                    .chain(attributed.then_some(quote))
                    .collect();
                assert_eq!(excerpts, expected, "{prose}");
            }
        }
    }

    fn assert_release_attribution(context: &str, tail: &str, attributed: bool) {
        let quote = "The river key lies under the slate step,";
        let aliases = ["Leda".to_owned()];
        for (separator, end) in [("—", "."), (" (", ").")] {
            let prose = format!("{context}“{quote}” Leda quietly said{separator}{tail}{end}");
            let ranges =
                directly_attributed_dialogue_ranges(&prose, &aliases, |_| false, |_, _| true);
            let excerpts: Vec<_> = ranges
                .iter()
                .map(|range| &prose[range.start..range.end])
                .collect();
            assert_eq!(excerpts, attributed.then_some(quote).as_slice(), "{prose}");
        }
    }

    #[test]
    fn release_attribution_preserves_the_answer_to_a_question() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Jonas did not look up";
        for (context, attributed) in [
            (
                "Leda had rehearsed one reply for the other finalist, namely her sister. ",
                false,
            ),
            (
                "Leda had rehearsed one reply for the other finalist, namely the woman in the red coat. ",
                false,
            ),
            (
                "They asked who she trusted. Leda had rehearsed one reply to the question: her sister. ",
                true,
            ),
            (
                "They asked what she would say. Leda had rehearsed one reply to the question, namely no comment. ",
                true,
            ),
            (
                "They asked who she trusted. Leda had rehearsed one reply to the question, namely her sister. ",
                true,
            ),
            (
                "They asked who she trusted. Leda had rehearsed one reply to the question, namely the woman in the red coat. ",
                true,
            ),
        ] {
            assert_release_attribution(context, tail, attributed);
        }
    }

    #[test]
    fn release_attribution_preserves_delivery_after_recovery() {
        let intercom = "The intercom clicked. Its speaker was broken. Leda said the words. ";
        let guard = "The guard rings. He is gagged. Leda says the agreed words. ";
        for (setup, sound, delivery, attributed) in [
            (intercom, "the intercom clicking", "", false),
            (guard, "the guard ringing", "", false),
            (
                intercom,
                "the intercom clicking",
                "The intercom said those words as Leda silently opened the door. ",
                true,
            ),
            (
                intercom,
                "the intercom clicking",
                "Once fixed, the intercom said them as Leda silently opened the door. ",
                true,
            ),
            (
                guard,
                "the guard ringing",
                "Once freed, the guard said them as Leda silently opened the door. ",
                true,
            ),
        ] {
            for manner in ["while", "by"] {
                let tail = format!(
                    "if she answered the door at the sound of {sound} {manner} saying those words to Jonas, Jonas blinked"
                );
                assert_release_attribution(&format!("{setup}{delivery}"), &tail, attributed);
            }
        }
    }

    #[test]
    fn release_attribution_preserves_the_human_court_recorder() {
        let tail = "if Ewan heard her, Orion saw nothing";
        for (context, attributed) in [
            (
                "Orion was the digital voice recorder on duty. The technician ejected its memory card. ",
                false,
            ),
            (
                "Orion was the digital court recorder on the shelf. The technician unplugged Orion. ",
                false,
            ),
            (
                "Orion was the court recorder on duty. The man had been taking testimony all morning. ",
                true,
            ),
            (
                "Orion was the digital court recorder on duty. The man had been taking testimony all morning. ",
                true,
            ),
            (
                "Orion was the electronic court recorder on duty. He kissed his wife goodbye before taking testimony. ",
                true,
            ),
        ] {
            assert_release_attribution(context, tail, attributed);
        }
    }

    #[test]
    fn direct_disclosure_survives_an_independent_observer() {
        assert_disclosure_tail(
            "if Ilya overheard her, the new arrival did not notice",
            true,
        );
        assert_disclosure_tail("if Ilya heard her, the masked woman did not notice", true);
        assert_disclosure_tail("if Ilya heard her, the gatekeeper did not flinch", true);
    }

    #[test]
    fn direct_disclosure_survives_speech_owned_by_a_distinct_role() {
        assert_disclosure_tail("if the gatekeeper spoke, Ilya did not look up", true);
        assert_disclosure_tail("if the blacksmith whispered, Ilya did not look up", true);
    }

    #[test]
    fn direct_disclosure_stays_unresolved_when_the_aside_can_scope_the_speaker() {
        for tail in [
            "only if Ilya pressed her",
            "if she whispered, Ilya did not look up",
            "if someone whispered, Ilya did not look up",
            "if Rook whispered, Ilya did not look up",
            "if Nara had said it, Ilya did not look up",
            "if the speaker whispered, Ilya did not look up",
            "if Ilya heard her, Rook did not notice",
            "if Ilya heard her, the speaker did not notice",
            "if Ilya heard her, it was only in her head",
            "if Ilya heard her, someone did not notice",
            "if Ilya heard her, the recording was quiet",
            "if Ilya heard her, she would only whisper it later",
            "but if she said it, Ilya did not look up",
            "but if Ilya asked, she would not have spoken at all",
        ] {
            assert_disclosure_tail(tail, false);
        }
    }

    #[test]
    fn direct_disclosure_keeps_other_reporting_verbs_in_the_original_condition() {
        assert_disclosure_tail("but if she muttered it, she would whisper it again", false);
    }

    #[test]
    fn direct_disclosure_keeps_conditional_replies_with_the_tagged_speaker() {
        assert_disclosure_tail(
            "but if she replied before dawn, she would whisper it",
            false,
        );
    }

    #[test]
    fn direct_disclosure_keeps_conditional_answers_with_the_tagged_speaker() {
        assert_disclosure_tail("but if Rook did answer, she would mutter it", false);
    }

    #[test]
    fn direct_disclosure_keeps_conditional_shouting_with_the_tagged_speaker() {
        assert_disclosure_tail("but if Nara shouted it, she would repeat it", false);
        assert_disclosure_tail("but if Ilya shouted it, she would repeat it", true);
    }

    #[test]
    fn direct_disclosure_keeps_conditional_speech_with_an_auxiliary_modifier() {
        assert_disclosure_tail(
            "but if she did in fact utter it, she would repeat it",
            false,
        );
        assert_disclosure_tail(
            "but if she did after all say it, she would repeat it",
            false,
        );
        assert_disclosure_tail(
            "but if Ilya did in fact utter it, she would repeat it",
            true,
        );
    }

    #[test]
    fn direct_disclosure_resolves_explicit_names_inside_nominal_subjects() {
        assert_disclosure_tail(
            "if Ilya heard her, the witness named Rook did not notice",
            false,
        );
        assert_disclosure_tail(
            "if Ilya heard her, the witness named Oona did not notice",
            true,
        );
        assert_disclosure_tail(
            "if Ilya heard her, the witness named Nara Vale did not notice",
            false,
        );
        assert_disclosure_tail(
            "if Ilya heard her, the witness named Nara Quinn did not notice",
            true,
        );
    }

    #[test]
    fn direct_disclosure_resolves_a_demonstrative_with_a_local_identity() {
        assert_disclosure_after(
            "Nara was the only guardian in the hall. ",
            "if Ilya heard her, that same guardian did not notice",
            false,
        );
        assert_disclosure_after(
            "Oona was the only guardian in the hall. ",
            "if Ilya heard her, that same guardian did not notice",
            true,
        );
    }

    #[test]
    fn direct_disclosure_keeps_a_locally_identified_role_with_the_tagged_speaker() {
        for (context, expected) in [
            (
                "Nara, the only night guard on shift, checked the lock. ",
                false,
            ),
            ("Nara was the night guard. ", false),
            ("The night guard was Nara. ", false),
            ("Nara was standing beside the night guard. ", true),
            ("Oona, the night guard, checked the lock. ", true),
            ("A night guard stood beside Nara. ", true),
        ] {
            assert_disclosure_after(
                context,
                "if the night guard whispered, Ilya did not blink",
                expected,
            );
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_an_answer_from_a_physical_response() {
        assert_disclosure_tail("if she answered the front door, Ilya did not blink", true);
        assert_disclosure_tail("if she did answer the side door, Ilya did not blink", true);
        assert_disclosure_tail("if she answered the question, Ilya did not blink", false);
        assert_disclosure_tail("if she answered at all, Ilya did not blink", false);
    }

    #[test]
    fn direct_disclosure_distinguishes_repeated_words_from_repeated_actions() {
        let context = "Nara tried the lock twice. ";
        assert_disclosure_after(
            context,
            "if she repeated her hand gesture, Ilya did not blink",
            true,
        );
        assert_disclosure_after(
            context,
            "if she repeated the motion again, Ilya did not blink",
            true,
        );
        assert_disclosure_after(
            context,
            "if she repeated the words, Ilya did not blink",
            false,
        );
        assert_disclosure_after(
            context,
            "if she repeated the gesture instruction, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_uses_the_nearer_explicit_referent_of_a_demonstrative() {
        let tail = "if the other guard heard her, that same guard did not see Oona";
        assert_disclosure_after("Nara was a guard. ", tail, true);
        assert_disclosure_after("Nara checked the lock. ", tail, true);
        assert_disclosure_after(
            "Nara was a guard. ",
            "if a different guard heard her, that same guard did not see Oona",
            true,
        );
        assert_disclosure_after(
            "Nara was the only guard by the gate. ",
            "if Ilya heard her, that same guard did not see Oona",
            false,
        );
        assert_disclosure_after(
            "Nara was a guard. ",
            "if the other porter heard her, that same guard did not see Oona",
            false,
        );
    }

    #[test]
    fn direct_disclosure_keeps_an_explicit_spoken_means_with_the_original_subject() {
        assert_disclosure_tail(
            "if she answered the front door by softly whispering the passphrase, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the front door by pressing the buzzer, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if a guard named Ilya answered the front door by saying those words, Oona did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_keeps_the_original_words_in_an_answer() {
        assert_disclosure_tail(
            "if she answered the front door with those same words, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the front door with her free hand, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_keeps_a_written_word_on_a_physical_object_independent() {
        assert_disclosure_tail(
            "if she answered the front door with a sign displaying words, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if she answered the front door with a card printed with words, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_checks_the_delivery_channel_of_a_repeated_motion() {
        assert_disclosure_after(
            "The board waited for Nara to restate its proposal. ",
            "if she repeated the motion carefully into the mouthpiece, Ilya did not blink",
            false,
        );
        assert_disclosure_after(
            "Nara had shown them how to open the latch. ",
            "if she repeated the motion carefully beside the microphone, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_distinguishes_a_rehearsed_line_from_a_physical_line() {
        assert_disclosure_tail(
            "if she answered the door using the line she had rehearsed, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door with the line she’d just recited, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door using the line she had knotted, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_distinguishes_a_delivery_channel_from_a_door_release() {
        assert_disclosure_tail(
            "if she repeated the motion through the loudspeaker, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door through the intercom by pressing its button without speaking, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_requires_concurrent_speech_to_point_to_the_quote() {
        assert_disclosure_tail(
            "if she answered the door by lifting the latch while speaking to Ilya about the weather, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if she answered the door by lifting the latch while saying those exact words, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door while quietly repeating those exact words, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_recognizes_spoken_means_with_an_addressee_or_topic() {
        assert_disclosure_tail(
            "if she answered the door by speaking about the ledger, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door by speaking softly to Ilya, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door at noon by saying those very words, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_resolves_roles_in_the_current_scene() {
        let tail = "if Ilya heard her, this same guard did not see Oona";
        assert_disclosure_after(
            "Nara was the only usher by the entrance. ",
            "if the usher said those words, Ilya blinked",
            false,
        );
        assert_disclosure_after(
            "Oona was the only usher by the entrance. ",
            "if Ilya heard her, the usher saw nothing",
            true,
        );
        for context in [
            "Nara was the only guard by the gate, while Ilya worked as a guard in the script. ",
            "Nara was the only guard by the gate, while Ilya was a guard at the tower in his dream. ",
        ] {
            assert_disclosure_after(context, tail, false);
        }
        for context in [
            "Nara was a guard by the gate, while Ilya worked as a guard in the theater. ",
            "Nara was a guard by the gate, while Ilya worked as a guard in the film studio. ",
            "Nara was a guard by the gate, while Ilya was a guard with a part in the play. ",
        ] {
            assert_disclosure_after(context, tail, true);
        }
    }

    #[test]
    fn direct_disclosure_resolves_a_same_role_demonstrative_to_a_named_nominal() {
        let context = "Nara was a guard by the gate. ";
        assert_disclosure_after(
            context,
            "if a guard called Ilya heard her, this same guard did not see Oona",
            true,
        );
        assert_disclosure_after(
            context,
            "if the guard named Rook heard her, this same guard did not see Oona",
            false,
        );
    }

    #[test]
    fn direct_disclosure_resolves_a_named_participants_explicit_local_role() {
        assert_disclosure_after(
            "Nara was a guard by the gate, while Ilya worked as a guard by the tower. ",
            "if Ilya heard her, the same guard did not see Oona",
            true,
        );
        assert_disclosure_after(
            "Nara was a guard by the gate, but Ilya was also a guard by the tower. ",
            "if Ilya heard her, the same guard did not see Oona",
            true,
        );
        assert_disclosure_after(
            "Nara was the only guard by the gate, while Ilya stood beside her. ",
            "if Ilya heard her, the same guard did not see Oona",
            false,
        );
    }

    #[test]
    fn direct_disclosure_keeps_a_speech_means_after_a_time_adjunct() {
        assert_disclosure_tail(
            "if she answered the door on her second attempt by pulling the latch, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if she answered the door on her second attempt by saying those words, Ilya did not blink",
            false,
        );
        assert_disclosure_tail(
            "if she answered the door after the bell rang by saying those words, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_resolves_the_referent_of_concurrent_words() {
        let context = "The sign on the door bore the words KEEP CLOSED. ";
        assert_disclosure_after(
            context,
            "if she answered the door by lifting the latch while repeating the words KEEP CLOSED, Ilya did not blink",
            true,
        );
        assert_disclosure_after(
            context,
            "if she answered the door by lifting the latch while repeating those exact words she had just said, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_allows_manner_between_speech_and_its_referent() {
        assert_disclosure_tail(
            "if she answered the door by lifting its latch while saying aloud the multiplication tables, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if she answered the door by lifting its latch while saying aloud those exact words, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_checks_what_a_speech_relative_clause_describes() {
        assert_disclosure_after(
            "A thin rope ran from Nara’s chair to the latch. ",
            "if she answered the door using the line she had said would pull the latch open, Ilya did not blink",
            true,
        );
        assert_disclosure_after(
            "A thin rope ran from Nara’s chair to the latch. ",
            "if she answered the door using the line she had rehearsed pulling from her chair, Ilya did not blink",
            true,
        );
        assert_disclosure_after(
            "Nara had practiced the reply she was supposed to give the visitor. ",
            "if she answered the door using the line she had rehearsed for the visitor, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_resolves_role_attachments_to_a_venue_or_a_work() {
        let tail = "if Ilya heard her, that same guard did not see Oona";
        for (context, expected) in [
            (
                "Nara was the only guard in the Film Studio that afternoon, while Ilya worked as a sound mixer by the door. ",
                false,
            ),
            (
                "Nara was a guard by the arch, while Ilya was a guard in the Dream Theater when the concert began. ",
                true,
            ),
            (
                "Nara was a guard by the arch, while Ilya was a guard in the film they were screening. ",
                false,
            ),
            (
                "Nara was a guard by the arch, while Ilya was a guard in the script Nara had written. ",
                false,
            ),
        ] {
            assert_disclosure_after(context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_preserves_explicit_names_before_a_lexical_predicate() {
        assert_disclosure_tail(
            "if the guard named Nara whispered, Ilya did not look up",
            false,
        );
        assert_disclosure_tail(
            "if the guard named Oona whispered, Ilya did not look up",
            true,
        );
    }

    #[test]
    fn direct_disclosure_distinguishes_a_recipient_from_an_infinitival_action() {
        assert_disclosure_tail(
            "if she answered the door using the line she had rehearsed to pull its latch, Ilya did not blink",
            true,
        );
        assert_disclosure_tail(
            "if she answered the door using the line she had said to every guest, Ilya did not blink",
            false,
        );
    }

    #[test]
    fn direct_disclosure_recovers_a_complete_finite_observation_with_a_named_object() {
        for (tail, expected) in [
            (
                "if Ilya heard Nara Vale, the other woman did not notice",
                true,
            ),
            ("if Ilya heard her, the other woman did not notice", true),
            ("if Ilya beside Nara, the other woman did not notice", false),
            ("if Ilya heard Nara, she did not notice", false),
        ] {
            assert_disclosure_tail(tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_requires_an_observer_when_equipment_is_described_as_hearing() {
        assert_disclosure_tail("if Ilya heard her, the microphone heard nothing", false);
        assert_disclosure_tail(
            "if Ilya heard her, the microphone engineer heard nothing",
            true,
        );
        assert_disclosure_tail("if Ilya heard her, the intercom heard nothing", false);
    }

    #[test]
    fn direct_disclosure_keeps_a_participial_modifier_with_the_role() {
        let condition = "if the recently promoted guard whispered, Oona did not blink";
        assert_disclosure_after(
            "Nara was the only recently promoted guard in the hall. ",
            condition,
            false,
        );
        assert_disclosure_after(
            "Ilya was the only recently promoted guard in the hall. ",
            condition,
            true,
        );
        assert_disclosure_after(
            "Oona was the recently promoted guard in the hall. ",
            "if Ilya heard her, the recently promoted guard flinched",
            true,
        );
        assert_disclosure_after(
            "Nara was the only recently promoted night guard in the hall. ",
            "if the recently promoted night guard whispered, Oona did not blink",
            false,
        );
        assert_disclosure_tail("if Ilya warned guards, Oona did not blink", true);
        assert_disclosure_tail("if the nurse warned guards, Oona did not blink", true);
    }

    #[test]
    fn direct_disclosure_requires_a_participant_for_a_perceptual_reaction() {
        let context = "The camera was disconnected. Ilya and the security guard waited. ";
        for (observer, predicate, expected) in [
            ("security guard", "saw nothing", true),
            ("security camera", "saw nothing", false),
            ("tape recorder", "heard nothing", false),
            ("guard with a camera", "saw nothing", false),
        ] {
            let tail = format!("if Ilya heard her, the {observer} {predicate}");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_means_with_the_participant_in_its_own_adjunct() {
        let context = "Ilya was testing his microphone. Nara was waiting by the latch. ";
        for (aside, expected) in [
            ("at noon by saying those exact words", false),
            (
                "at the sound of Ilya testing the microphone by tapping its grille",
                true,
            ),
            (
                "at the sound of Ilya testing the microphone by saying his own name",
                true,
            ),
            (
                "at the sound of them testing the microphone by saying their names",
                true,
            ),
        ] {
            let tail = format!("if she answered the door {aside}, Oona did not look up");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_allows_time_adjuncts_on_a_spoken_line() {
        let context = "Nara rehearsed a reply for the visitor. ";
        for (adjunct, expected) in [
            ("yesterday", false),
            ("tomorrow", false),
            ("at dawn", false),
            ("pulling yesterday", true),
            ("to pull its latch", true),
        ] {
            let tail = format!(
                "if she answered the door using the line she had rehearsed {adjunct}, Ilya did not blink"
            );
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_resolves_a_definite_reply_only_with_a_unique_antecedent() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        assert_disclosure_after(
            "Nara had memorized one reply for the visitor and agreed to use it only if the visitor knocked twice. ",
            tail,
            false,
        );
        assert_disclosure_after(
            "Nara had memorized two replies for the visitor. ",
            tail,
            true,
        );
        assert_disclosure_tail(tail, true);
    }

    #[test]
    fn direct_disclosure_keeps_an_object_gap_relative_inside_the_work() {
        let tail = "if Ilya heard her, that same guard did not see Oona";
        for (work_or_venue, expected) in [
            ("the film they chose", false),
            ("the film Nara cut", false),
            ("the film she made", false),
            ("the Film Studio on the east side", true),
        ] {
            let context = format!(
                "Nara was the only guard by the arch, while Ilya was a guard in {work_or_venue}. "
            );
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_uses_a_locally_introduced_observer() {
        for (context, observer, expected) in [
            (
                "Oona was the detective assigned to watch the porch. ",
                "detective",
                true,
            ),
            ("Oona was the only usher at the hall. ", "usher", true),
            ("Nara was the only usher at the hall. ", "usher", false),
            (
                "The disconnected recorder lay on the shelf. ",
                "recorder",
                false,
            ),
            (
                "The detective was neither named nor present. ",
                "detective",
                false,
            ),
        ] {
            let tail = format!("if Ilya heard her, the {observer} saw nothing");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_a_definite_reply_with_stated_words() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (content, expected) in [
            ("the inn was closed", true),
            ("the ledger was under the stair", false),
            ("the ledger was above the stair", true),
            ("the ledger was not under the stair", true),
        ] {
            let context = format!("Nara had rehearsed one reply for the visitor: {content}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_means_on_the_resumed_action() {
        let context = "The latch would click when the speaking hatch opened. ";
        for (delivery, expected) in [
            (
                "after the sound of the latch clicking and did so by saying those words",
                false,
            ),
            (
                "after the sound of the latch clicking by saying those exact words",
                false,
            ),
            (
                "by saying those exact words after the sound of the latch clicking",
                false,
            ),
            (
                "after the sound of the latch clicking and did so by opening it",
                true,
            ),
            (
                "at the sound of Ilya testing the microphone by saying his name",
                true,
            ),
        ] {
            let tail = format!("if she answered the door {delivery}, Oona did not blink");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_accepts_compound_timing_on_a_spoken_line() {
        let tail = "if she answered the door using the line she had rehearsed last night, Ilya did not blink";
        assert_disclosure_after("Nara rehearsed a reply. ", tail, false);
        let physical = "if she answered the door using the line she had rehearsed pulling last night, Ilya did not blink";
        assert_disclosure_after("A rope pulled the latch. ", physical, true);
    }

    #[test]
    fn direct_disclosure_recognizes_an_editor_introduced_outside_the_role_clause() {
        let tail = "if Ilya heard her, that same guard did not see Oona";
        let setup =
            "Oona chose the film. Nara was the only guard by the arch, while Ilya was a guard in ";
        assert_disclosure_after(&format!("{setup}the film Oona chose. "), tail, false);
        assert_disclosure_after(
            &format!("{setup}the Film Studio on the east side. "),
            tail,
            true,
        );
    }

    #[test]
    fn direct_disclosure_preserves_participant_type_across_a_local_name() {
        for (context, observation, expected) in [
            (
                "Orion was a disconnected device. Orion was the security camera on the porch. ",
                "the security camera saw nothing",
                false,
            ),
            (
                "Orion had no power. Orion was the recorder on the shelf. ",
                "the recorder noticed no motion",
                false,
            ),
            (
                "Orion was a disconnected device. Orion was the security camera on the porch. ",
                "Orion saw nothing",
                false,
            ),
            (
                "Orion was a disconnected device. Oona was the only usher at the hall. ",
                "the usher noticed the dropped key",
                true,
            ),
            (
                "Orion was a disconnected device. Orion was the guard at the gate. ",
                "the guard saw nothing",
                false,
            ),
            (
                "Orion was a disconnected device. Orion was the guard at the gate. ",
                "the guard did not flinch",
                false,
            ),
            (
                "Oona was the only usher at the hall. ",
                "Oona noticed the dropped key",
                true,
            ),
        ] {
            let tail = format!("if Ilya heard her, {observation}");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_reply_content_from_clock_punctuation() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (introduction, expected) in [
            ("for the visitor arriving at 9:30", false),
            ("for the visitor arriving at nine thirty", false),
            (
                "for the visitor arriving at 9:30: the ledger was under the stair",
                false,
            ),
            ("for the visitor arriving at 9:30: the inn was closed", true),
        ] {
            let context = format!("Nara had rehearsed one reply {introduction}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_compares_explicitly_apposed_reply_content() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (words, expected) in [
            ("that the inn was closed", true),
            ("that the ledger was under the stair", false),
            ("the ledger was not under the stair", true),
        ] {
            let context = format!("Nara had rehearsed one reply for the visitor, namely {words}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_the_means_with_a_transitive_sound_event() {
        for (narration, event, expected) in [
            (
                "The guard rang the bell by saying his name. Nara always opened the door silently. ",
                "at the sound of the guard ringing the bell by saying his name",
                true,
            ),
            (
                "Ilya rang the bell by saying his name. Nara always opened the door silently. ",
                "at the sound of Ilya ringing the bell by saying his name",
                true,
            ),
            (
                "The guard rang at noon. Nara always opened the door silently. ",
                "at the sound of the guard ringing by saying his name",
                true,
            ),
            (
                "The latch clicked as it opened. ",
                "after the sound of the latch clicking by saying those exact words",
                false,
            ),
            (
                "The latch clicked as it opened. ",
                "after the sound of the latch clicking and did so by opening it",
                true,
            ),
        ] {
            let tail = format!("if she answered the door {event}, Oona did not blink");
            assert_disclosure_after(narration, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_preserves_a_named_observer_without_authority() {
        let tail = "if Ilya heard her, Oona saw nothing";
        assert_disclosure_after(
            "The council held all the authority. Oona had no power. Oona was the mayor in name only. ",
            tail,
            true,
        );
        assert_disclosure_after(
            "The council held all the authority. Oona was the mayor in name only. ",
            tail,
            true,
        );
        assert_disclosure_after(
            "Orion had no power. Orion was the recorder on the shelf. ",
            "if Ilya heard her, Orion saw nothing",
            false,
        );
    }

    #[test]
    fn direct_disclosure_resolves_an_explicit_name_before_its_shared_role() {
        let context = "Oona was the only human on watch. Orion was a disconnected machine. Orion was the guard at the west door. ";
        for (observer, expected) in [
            ("the guard named Oona", true),
            ("Oona", true),
            ("the guard named Orion", false),
            ("Orion", false),
            ("the security camera named Vega", false),
        ] {
            let tail = format!("if Ilya heard her, {observer} saw nothing");
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_an_apposed_recipient_from_reply_content() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (introduction, expected) in [
            ("for the only guest, namely Oona", false),
            ("for Oona, the only guest", false),
            ("for the only guest, namely that the inn was closed", true),
            (
                "for the only guest, namely that the ledger was under the stair",
                false,
            ),
        ] {
            let context = format!("Nara had rehearsed one reply {introduction}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_the_outer_means_after_a_modified_sound() {
        let tail = "if she answered the door after the sound of the latch clicking by saying those exact words, Ilya did not blink";
        assert_disclosure_after(
            "The latch clicked loudly. Nara was to say the agreed words once it opened. ",
            tail,
            false,
        );
        assert_disclosure_after("The latch clicked. ", tail, false);
        assert_disclosure_after(
            "The latch clicked loudly. ",
            "if she answered the door after the sound of the latch clicking by opening it, Ilya did not blink",
            true,
        );
    }

    #[test]
    fn direct_disclosure_checks_concurrent_speech_after_a_completed_sound() {
        let context = "The latch clicked. Nara was to say the agreed words once it opened. ";
        for (activity, expected) in [
            ("saying those exact words", false),
            ("opening the hatch", true),
            ("reciting the multiplication tables", true),
        ] {
            let tail = format!(
                "if she answered the door after the sound of the latch clicking while {activity}, Ilya did not blink"
            );
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_device_identity_across_locations() {
        let tail = "if Ilya heard her, Orion saw nothing";
        for (context, expected) in [
            (
                "Orion was the only video camera on the shelf. Orion ran on batteries. Orion had no power. ",
                false,
            ),
            (
                "Orion was a camera operator stationed at the tripod. Only the director could act. Orion had no power. ",
                true,
            ),
            (
                "Orion was the only video camera on the tripod. Orion ran on batteries. Orion had no power. ",
                false,
            ),
            (
                "Orion was the only video camera above the entrance. Orion ran on batteries. Orion had no power. ",
                false,
            ),
            (
                "Orion was a digital recorder on the desk. It ran on batteries. Orion had no power. ",
                false,
            ),
        ] {
            assert_disclosure_after(context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_checks_the_source_of_a_recorders_power() {
        let tail = "if Ilya heard her, Orion saw nothing";
        for (context, expected) in [
            (
                "Orion was the court recorder of testimony. Orion had no power. ",
                true,
            ),
            ("Orion was the recorder. Vega ran on batteries. ", true),
            ("Orion was the recorder. Orion ran on batteries. ", false),
            ("Orion was the recorder. It ran on batteries. ", false),
        ] {
            assert_disclosure_after(context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_a_device_from_an_observers_equipment() {
        let tail = "if Ilya heard her, Orion saw nothing";
        assert_disclosure_after("Orion was a guard with a camera. ", tail, true);
        assert_disclosure_after("Orion was a camera with a cracked lens. ", tail, false);
    }

    #[test]
    fn direct_disclosure_resolves_equipment_from_its_own_description() {
        let tail = "if Ilya heard her, Orion saw nothing";
        for (context, expected) in [
            (
                "Orion was the court recorder of testimony. Orion had no power. ",
                true,
            ),
            (
                "Orion was the court recorder with a digital recorder. ",
                true,
            ),
            (
                "Orion was the recorder. Orion interviewed the witness. ",
                true,
            ),
            (
                "Orion was the analog audio recorder with a cracked display. ",
                false,
            ),
            ("Orion was a machine running on backup power. ", false),
            ("Orion was the digital voice recorder on the shelf. ", false),
        ] {
            assert_disclosure_after(context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_resolves_the_head_of_an_apposed_recipient() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (introduction, expected) in [
            ("for the visitor, namely no comment", true),
            ("for the visitor, namely “the woman in the red coat”", true),
            (
                "for the visitor, namely that her sister had already left",
                true,
            ),
            ("for the visitor, namely Oona", false),
            ("for the visitor, namely the woman in the red coat", false),
            ("for the other finalist, namely her sister", false),
            ("for the guest, namely the usher by the entrance", false),
        ] {
            let context = format!("Nara had rehearsed one reply {introduction}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_uses_attributed_delivery_after_a_completed_sound() {
        let guard = "The guard rings in the hall. ";
        let intercom = "The intercom clicked in the hall. ";
        for (prefix, actor, evidence, expected) in [
            (
                guard,
                "the guard ringing",
                "He is gagged. Ilya said the agreed words to Nara. ",
                true,
            ),
            (
                guard,
                "the guard ringing",
                "Ilya cannot speak. Nara said the agreed words to Ilya. ",
                true,
            ),
            (
                guard,
                "the guard ringing",
                "Nara said the agreed words to Ilya. ",
                true,
            ),
            (
                intercom,
                "the intercom clicking",
                "It played the password to Ilya. Nara said the agreed words to Ilya. ",
                true,
            ),
            (
                intercom,
                "the intercom clicking",
                "Its speaker had been removed. Nara opened the door by saying the agreed words to Ilya. ",
                false,
            ),
            (
                guard,
                "the guard ringing",
                "He is gagged. Nara must say the agreed words to Ilya. ",
                false,
            ),
        ] {
            let context = format!("{prefix}{evidence}");
            for manner in ["by", "while"] {
                let tail = format!(
                    "if she answered the door at the sound of {actor} {manner} saying those words to Ilya, Ilya blinked"
                );
                assert_disclosure_after(&context, &tail, expected);
            }
        }
    }

    #[test]
    fn direct_disclosure_uses_the_quoted_deliverers_tag() {
        let tail = "if she answered the door at the sound of the guard ringing while saying those words to Ilya, Ilya blinked";
        for (evidence, attributed, prior_quotes) in [
            ("“Wait,” Nara said to Ilya. ", true, &["Wait,"][..]),
            (
                "“Open,” Ilya said to Nara using the agreed words. ",
                true,
                &[][..],
            ),
            (
                "“Open,” Nara said to Ilya using the agreed words. ",
                false,
                &["Open,"][..],
            ),
        ] {
            let context = format!("The guard rings in the hall. He cannot speak. {evidence}");
            assert_disclosure_after_with_prior(&context, tail, attributed, prior_quotes);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_short_reply_wording_from_its_recipient() {
        let tail = "if she answered the door by lifting the latch while repeating the reply, Ilya did not blink";
        for (introduction, expected) in [
            ("for the visitor, namely Oona", false),
            ("for the visitor: no comment", true),
            ("for the visitor, namely that she would say nothing", true),
            ("for the visitor, namely no comment", true),
            ("for the visitor, namely a firm no", true),
            ("for the visitor, namely no", true),
        ] {
            let context = format!("Nara had rehearsed one reply {introduction}. ");
            assert_disclosure_after(&context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_the_tagged_speaker_as_a_distinct_recipient() {
        let guard = "The guard rings loudly in the hall. He says the password to Nara. Nara works the latch in silence. ";
        let intercom = "The intercom clicked. It played the recorded password for Nara. She worked the latch in silence. ";
        let latch = "The latch clicked loudly. Nara always said the agreed words once it opened. ";
        for (context, sound, delivery, expected) in [
            (
                guard,
                "the guard ringing a bell",
                "while saying those words to Nara",
                true,
            ),
            (guard, "the guard ringing", "while lifting the latch", true),
            (
                latch,
                "the latch clicking",
                "while saying those words to Ilya",
                false,
            ),
            (
                guard,
                "the guard ringing",
                "while saying those words to Nara",
                true,
            ),
            (
                intercom,
                "the intercom clicking",
                "while saying those words to Nara Vale",
                true,
            ),
            (
                guard,
                "the guard ringing",
                "by saying those words to Nara",
                true,
            ),
        ] {
            let tail = format!(
                "if she answered the door at the sound of {sound} {delivery}, Ilya blinked"
            );
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_checks_the_addressee_of_the_delivery_itself() {
        let context = "The latch clicked. Nara was to read the note to Ilya. ";
        let tail = "if she answered the door at the sound of the latch clicking by saying the note about Nara to Ilya, Ilya blinked";
        assert_disclosure_after(context, tail, false);
        let tail = "if she answered the door at the sound of the latch clicking by saying the note for Nara to Ilya, Ilya blinked";
        assert_disclosure_after(context, tail, false);
    }

    #[test]
    fn direct_disclosure_does_not_reassign_a_distinct_deliverers_speech() {
        for (context, sound, expected) in [
            (
                "The latch clicks in the hall. Nara opens the door by speaking to Ilya. ",
                "the latch clicking",
                false,
            ),
            (
                "The guard rings loudly in the hall. He says the password to Ilya. Nara works the latch in silence. ",
                "the guard ringing",
                true,
            ),
            (
                "The intercom clicks in the hall. It plays the password for Ilya. Nara works the latch in silence. ",
                "the intercom clicking",
                true,
            ),
            (
                "The guard rings loudly in the hall. Nara was the guard in the hall. ",
                "the guard ringing",
                false,
            ),
        ] {
            let tail = format!(
                "if she answered the door at the sound of {sound} while saying those words to Ilya, Ilya blinked"
            );
            assert_disclosure_after(context, &tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_retains_the_observer_identity_with_or_without_an_object() {
        let context = "Nara was the only guard in the hall. ";
        for (tail, expected) in [
            (
                "if Ilya heard her, that same guard did not notice the broken lock",
                false,
            ),
            ("if Ilya heard her, that same guard did not notice", false),
            (
                "if Ilya heard her, the other guard did not notice the broken lock",
                true,
            ),
            (
                "if Ilya heard her, Oona did not notice the broken lock",
                true,
            ),
        ] {
            assert_disclosure_after(context, tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_distinguishes_a_future_repeat_from_a_qualified_utterance() {
        for (tail, expected) in [
            (
                "but if Ilya pressed her, she would only whisper it in her imagination",
                true,
            ),
            (
                "but if she spoke at all, she would only whisper it in her imagination",
                false,
            ),
            (
                "but only if Ilya pressed her, she would whisper it in her imagination",
                false,
            ),
        ] {
            assert_disclosure_tail(tail, expected);
        }
    }

    #[test]
    fn direct_disclosure_keeps_modal_speech_in_the_original_condition() {
        assert_disclosure_tail("if Rook might have spoken, Ilya did not look up", false);
    }

    #[test]
    fn direct_disclosure_treats_a_role_alias_as_the_tagged_speaker() {
        let aliases = ["Nara".to_string(), "Gatekeeper".to_string()];
        for prose in [
            "“The ledger is under the stair,” Nara said—if the gatekeeper spoke, Ilya did not notice.",
            "“The ledger is under the stair,” Nara said—if Ilya heard her, the gatekeeper did not notice.",
        ] {
            assert!(
                directly_attributed_dialogue_ranges(prose, &aliases, |_| false, |_, _| true)
                    .is_empty(),
                "{prose}"
            );
        }
    }

    #[test]
    fn direct_disclosure_survives_a_contrasting_hypothetical_utterance() {
        assert_disclosure_tail("but if Ilya asked again, she would only mutter it", true);
    }

    #[test]
    fn direct_disclosure_requires_an_asserted_tag_before_a_contrast() {
        let aliases = ["Nara Vale".to_string(), "Nara".to_string()];
        for (prose, expected) in [
            (
                "Nara said, “The ledger is under the stair”—but if Ilya asked again, she would mutter it.",
                1,
            ),
            (
                "“The ledger is under the stair,” Nara would say, but if Ilya asked again, she would mutter it.",
                0,
            ),
            (
                "“The ledger is under the stair,” Nara said only if Ilya asked again.",
                0,
            ),
        ] {
            let ranges =
                directly_attributed_dialogue_ranges(prose, &aliases, |_| false, |_, _| true);
            assert_eq!(ranges.len(), expected, "{prose}");
        }
    }

    fn jim_dalton_character() -> VoiceDriftCharacter {
        VoiceDriftCharacter {
            id: "character:jim_dalton".to_string(),
            name: "Jim Dalton".to_string(),
        }
    }

    #[test]
    fn forbidden_phrase_regression_fixture_jim_dalton_voice() {
        let profile = CharacterVoiceProfileData {
            tone: Some("plainspoken".to_string()),
            vocabulary: vec!["dock".to_string(), "ledger".to_string()],
            sentence_structure: vec!["short declarative".to_string()],
            tics: vec!["keeps answers clipped".to_string()],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec!["Keep it clean and keep it moving.".to_string()],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = "Jim Dalton said, \"As you know, the ledgers are already burned.\" and tapped the table.";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding.kind, VoiceDriftKind::ForbiddenPhrase);
        assert_eq!(finding.character_id, "character:jim_dalton");
        assert_eq!(finding.forbidden_phrase.as_deref(), Some("as you know"));
        assert_eq!(finding.matched_text.as_deref(), Some("As you know"));
    }

    #[test]
    fn forbidden_phrase_handles_multibyte_boundary_in_pre_quote_window() {
        let profile = CharacterVoiceProfileData {
            tone: Some("plainspoken".to_string()),
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = format!("a—{}\"As you know,\" Jim Dalton said.", "b".repeat(138));

        let findings = check_voice_drift(&scene_text, &jim_dalton_character(), &profile);

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].matched_text.as_deref(), Some("As you know"));
    }

    #[test]
    fn forbidden_phrase_handles_multibyte_boundary_in_post_quote_window() {
        let profile = CharacterVoiceProfileData {
            tone: Some("plainspoken".to_string()),
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = format!("\"As you know,\" Jim Dalton said. {}—z", "b".repeat(139));

        let findings = check_voice_drift(&scene_text, &jim_dalton_character(), &profile);

        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].matched_text.as_deref(), Some("As you know"));
    }

    #[test]
    fn no_findings_when_forbidden_phrase_is_absent() {
        let profile = CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = "Jim Dalton said, \"Keep it moving.\"";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert!(findings.is_empty());
    }

    #[test]
    fn does_not_misattribute_phrase_spoken_by_another_character() {
        let profile = CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text =
            "Jim Dalton watched the door while Sara Vale said, \"As you know, the lock was cut.\"";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert!(findings.is_empty());
    }

    #[test]
    fn recognizes_trailing_attribution_quote_then_name_verb() {
        let profile = CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = "\"As you know, the lock was cut,\" Jim Dalton said.";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn recognizes_leading_attribution_said_name_then_quote() {
        let profile = CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = "Said Jim Dalton, \"As you know, the lock was cut.\"";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn supports_curly_quotes_for_attributed_dialogue() {
        let profile = CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec!["as you know".to_string()],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        };
        let scene_text = "Jim Dalton said, “As you know, the lock was cut.”";
        let findings = check_voice_drift(scene_text, &jim_dalton_character(), &profile);
        assert_eq!(findings.len(), 1);
    }
}
