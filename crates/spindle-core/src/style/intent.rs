//! Resolve explicit style directions before rendering advice or scanning prose.
//! The scanner and the reader questions must see the same project-level signals.

use super::{StyleIntent, is_negated_before, is_qualified_tonal_humor};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Default, Clone, Copy)]
struct Signal {
    requested: bool,
    declined: bool,
}

impl Signal {
    fn observe(&mut self, negative: bool) {
        if negative {
            self.declined = true;
        } else {
            self.requested = true;
        }
    }

    fn wants(self) -> bool {
        self.requested && !self.declined
    }
}

#[derive(Default)]
struct ClauseIntent {
    comedy: Signal,
    pace: Signal,
    hooks: Signal,
    progression: Signal,
    litrpg: Signal,
    scifi: Signal,
    explicit: Signal,
    serial: Signal,
    literary: Signal,
}

static CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\n.;!?—–]+|\b(?:but|yet|however|whereas)\b").unwrap());
const REJECTING_PREDICATE: &str = "(?:still )?(?:forbidden|banned|unwanted|prohibited|off limits|to be avoided|not (?:allowed|wanted|desired))";
const REMOVAL_VERBS: &str = "remove|cut|omit|drop|exclude|eliminate";
// Use the same action vocabulary to split coordinated requests, to end
// a negative list and to recognize present instructions about older work.
static ACTION_VERBS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "keep|retain|restore|preserve|add|use|make|include|avoid|prefer|require|allow|end|close|start|open|lean|bring|give|want|{REMOVAL_VERBS}"
    )
});
// Address, volition and obligation can mark an author request inside a
// sentence. A personal pronoun followed by an action can also narrate it.
const REQUEST_LEAD: &str = concat!(
    r"please|(?:can|could|will|would) you(?: please)?|",
    r"(?:i|we)(?:(?:'d| would) (?:like|love|prefer) to| (?:should|must|need to))|let's",
);
static EXPLICIT_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?:(?:{REQUEST_LEAD})\b|(?:i|we) (?:(?:do not|never) )?(?:want|prefer|need)\b)"
    ))
    .unwrap()
});
static REQUEST_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?:(?:and|or) )?(?:(?:{REQUEST_LEAD}) )?(?:(?:do not|never) )?(?:{})\b",
        *ACTION_VERBS
    ))
    .unwrap()
});
static NEGATIVE_LIST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(?:no|avoid|without|never|do not|don't|zero|{REMOVAL_VERBS})\b"
    ))
    .unwrap()
});
static EMBEDDED_WHERE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:avoid|never|no|without|do not)\b[^,.;!?—–\n]*?(\bwhere\b[^,.;!?—–\n]*)")
        .unwrap()
});
static REJECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^\s+(?:(?:is|are|was|were|remains?|must be|should be)\s+)?(?:{REJECTING_PREDICATE})\b"
    ))
    .unwrap()
});
static OPENING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:opens?|openings?|starts?|begins?|beginnings?|first (?:page|line|paragraph))\b",
    )
    .unwrap()
});
static ENDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:ends?|endings?|closes?|closers?|closing|finish(?:es)?|final (?:page|line|paragraph)|resolution)\b").unwrap()
});

// A modifier with no noun of its own can share the subject of a preceding
// adjective, or the noun that follows a list of adjectives.
fn pace_target(text: &str, cue_start: usize, cue_end: usize) -> (&str, usize) {
    static COORDINATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:and|or)\b").unwrap());
    static PREDICATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:punchy|snappy|fast[ -]paced)$").unwrap());
    static BARE_MODIFIER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:use|keep|make|prefer|write|want|avoid)\s+)?(?:\w+ly\s+|very\s+|quite\s+)*",
            r"(?:punchy|snappy|fast[ -]paced)(?:\s+(?:\w+ly|throughout(?:\s+the\s+",
            r"(?:book|novel|story))?))?$",
        ))
        .unwrap()
    });
    let left = COORDINATOR.find_iter(&text[..cue_start]).last();
    let right = COORDINATOR.find_at(text, cue_end);
    let start = left.map_or(0, |m| m.end());
    let end = right.map_or(text.len(), |m| m.start());
    let target = &text[start..end];
    let cue = cue_start - start;
    if !BARE_MODIFIER.is_match(target.trim()) {
        return (target, cue);
    }
    if let Some(left) = left
        && let Some(previous) = COORDINATOR
            .split(&text[..left.start()])
            .map(str::trim)
            .filter(|phrase| !BARE_MODIFIER.is_match(phrase))
            .last()
        && let Some(modifier) = PREDICATIVE.find(previous)
    {
        return (previous, modifier.start());
    }
    if let Some(right) = right
        && let Some(next) = COORDINATOR
            .split(&text[right.end()..])
            .map(str::trim)
            .find(|phrase| !BARE_MODIFIER.is_match(phrase))
    {
        // The shared modifier comes before the borrowed target.
        return (next, 0);
    }
    (target, cue)
}

fn local_pace(text: &str, at: regex::Match<'_>) -> bool {
    static LOCAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:dialogue|banter|alerts?|titles?|headings?|one-liners?|sentences?|",
            r"opening|prologue|epilogue|chases?|only (?:when|in|during|for)|during the|",
            r"(?:chapter|scene|section|paragraph|act|page)|",
            r"(?:chapters|scenes|sections|paragraphs|acts|pages) (?:\d+|[ivxlcdm]+))\b",
        ))
        .unwrap()
    });
    static WHOLE_SPAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:each|every)\s+(?:chapter|scene|section|paragraph|act|page)\b|",
            r"\bfrom\s+(?:the\s+)?(?:prologue|(?:first|initial|opening)",
            r"(?:\s+(?:chapter|scene|section|paragraph|act|page))?|",
            r"(?:chapter|scene|section|act|page)\s+(?:one|1|i))\s+(?:to|through|until)\s+",
            r"(?:the\s+)?(?:epilogue|(?:last|final|closing)\s+",
            r"(?:chapter|scene|section|paragraph|act|page))\b",
        ))
        .unwrap()
    });
    static RANGE_CONTAINER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s+(?:of|in|within|inside|during|throughout|across)\s+").unwrap()
    });
    static WORK_CONTAINER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:the|this|our|my|your)\s+)?(?:(?:entire|whole)\s+)?",
            r"(?:novel|book|story|work|manuscript|series)\b",
            // These postmodifiers specify the extent of the same container.
            r"(?:\s+(?:as\s+(?:a|one)\s+whole|in\s+(?:its\s+entirety|full)|overall|entirely))?",
            r"(?P<manner>\s+without\b.*)?\s*$",
        ))
        .unwrap()
    });
    static MANNER_ACTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s+without\s+(?:\w+ly\s+)*\p{L}+ing\b").unwrap());
    let scope = purpose_scope(text, at.start());
    let (target, cue) = pace_target(
        &text[scope.clone()],
        at.start() - scope.start,
        at.end() - scope.start,
    );
    let mut start = 0;
    for span in WHOLE_SPAN.find_iter(target) {
        if LOCAL.is_match(&target[start..span.start()]) {
            return true;
        }
        start = span.end();
        let suffix = &target[start..];
        // A possessive or nested location can restrict a work container.
        if span.as_str().starts_with("from")
            && let Some(container) = RANGE_CONTAINER.find(suffix)
        {
            let Some(work) = WORK_CONTAINER.captures(&suffix[container.end()..]) else {
                return true;
            };
            // A manner action can mention a local unit without making it
            // the target. A noun phrase after "without" can exclude a unit.
            if let Some(manner) = work.name("manner")
                && MANNER_ACTION.is_match(manner.as_str())
            {
                let manner_start = start + container.end() + manner.start();
                return cue >= manner_start && LOCAL.is_match(manner.as_str());
            }
        }
    }
    LOCAL.is_match(&target[start..])
}

fn negative(text: &str, at: regex::Match<'_>) -> bool {
    negative_at(text, at.start(), &text[at.end()..])
}

fn purpose_scope(text: &str, at: usize) -> Range<usize> {
    // Infinitives after these verbs complete the action expressed by the
    // verb. The same verbs can introduce an independent purpose themselves.
    const SELECTORS: &str = concat!(
        "try|attempt|aim|want|plan|need|seek|choose|intend|promise|ask|tell|order|instruct|",
        "allow|permit|require|force|help|urge|advise|encourage|persuade|expect",
    );
    static PURPOSE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            concat!(
                r"\b(?:(in order to|so as to|so that)|(to)\s+(?:not\s+)?",
                r"(?:keep|make|maintain|preserve|ensure|let|give|leave|use|write|",
                r"end|close|finish|open|begin|start|{})\b)",
            ),
            SELECTORS
        ))
        .unwrap()
    });
    static VERBAL_COMPLEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(concat!(
            r"(?:\brefus(?:e|es|ing)|(?:^\s*|\b(?:do not|don't|dont|never|not|without|avoid|to)\s+)",
            r"(?:\w+ly\s+)*(?:{}|trying|attempting|aiming|asking|telling|ordering|instructing|",
            r"allowing|permitting|requiring|forcing|helping|urging|advising|encouraging|persuading))\b",
        ), SELECTORS))
        .unwrap()
    });
    static NOMINAL_COMPLEMENT: LazyLock<Regex> = LazyLock::new(|| {
        // These heads select an infinitive to name the intended action of a
        // plan, inclination, obligation, or grant of authority.
        Regex::new(concat!(
            r"\b(?:aim|attempt|decision|demand|desire|directive|duty|duties|effort|expectation|inclination|instruction|",
            r"impulse|invitation|need|obligation|order|permission|plan|pressure|promise|",
            r"request|requirement|temptation|tendency|tendencies|urge)(?:s)?\s*$",
        ))
        .unwrap()
    });
    static PREDICATE_COMPLEMENT: LazyLock<Regex> = LazyLock::new(|| {
        // Predicative adjectives, passive participles and the periphrastic
        // modal "have to" can also select the action expressed by an infinitive.
        Regex::new(concat!(
            // A nearby negation identifies the modal form. Bare "have"
            // can finish a possessive clause before an independent purpose.
            r"\b(?:not|never)\s+(?:(?:\w+ly|ever|still)\s+)*(?:have|has|had)\s*$|",
            r"\b(?:able|allowed|bound|compelled|encouraged|expected|forced|free|inclined|",
            r"obliged|obligated|permitted|persuaded|prepared|pressured|ready|reluctant|",
            r"required|supposed|tempted|unwilling|willing)",
            r"(?:\s+by\s+[\w'-]+(?:\s+[\w'-]+)*)?\s*$",
        ))
        .unwrap()
    });
    let mut start = 0;
    for marker in PURPOSE.captures_iter(text) {
        let Some(boundary) = marker.get(1).or_else(|| marker.get(2)) else {
            continue;
        };
        let host = &text[start..boundary.start()];
        // A selected infinitive completes its host direction. Explicit
        // purpose markers introduce a new scope even after selecting heads.
        if marker.get(1).is_none()
            && (NOMINAL_COMPLEMENT.is_match(host)
                || PREDICATE_COMPLEMENT.is_match(host)
                || VERBAL_COMPLEMENT.is_match(host))
        {
            continue;
        }
        if boundary.start() > at {
            return start..boundary.start();
        }
        start = boundary.end();
    }
    start..text.len()
}

// A direction to remove a feature has the opposite polarity of a
// direction to use it. Restrict this to the object of the action:
// "cut to a funny scene" and "cut X from a comedy" are not removals
// of comedy. The caller has already separated independent imperatives.
fn removal_target(prefix: &str) -> bool {
    static ACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(concat!(
            r"(?:^|\b(?:please|do|not|never|to|must|should|could|can|will|would|we|i|still|now|and|or)\s+)",
            r"(?:{})\b",
        ), REMOVAL_VERBS))
        .unwrap()
    });
    static COMPLEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:to|from|away|back|into|between|before|after|for|with|without|while)\b")
            .unwrap()
    });
    ACTION
        .find_iter(prefix)
        .last()
        .is_some_and(|verb| !COMPLEMENT.is_match(&prefix[verb.end()..]))
}

fn negative_at(text: &str, start: usize, suffix: &str) -> bool {
    // In "comedy and fast pacing are prohibited", the predicate rejects
    // both noun phrases. A separate imperative has already been split off.
    static REJECTED_LIST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^\s+(?:and|or)\s+.+\s+(?:are|were|remain|must be|should be)\s+(?:{REJECTING_PREDICATE})\b"
        ))
        .unwrap()
    });
    static DENIED_ACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s+(?:should|must|shall|will|may|can|could)\s+not\b").unwrap()
    });
    let scope_start = purpose_scope(text, start).start;
    let negated = is_negated_before(&text[scope_start..], start - scope_start);
    (negated != removal_target(&text[scope_start..start]))
        || REJECTION.is_match(suffix)
        || REJECTED_LIST.is_match(suffix)
        || DENIED_ACTION.is_match(suffix)
}

// A relative clause immediately after the beat can use placement verbs in
// the description itself. Resume at an explicit placement predicate that
// follows that description, preserving both its position and polarity.
fn ending_suffix<'a>(prefix: &str, suffix: &'a str) -> &'a str {
    static RELATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s+(?:that|which)\s+").unwrap());
    static PRECEDING_PLACEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:ends?|closes?|finish(?:es)?|opens?|starts?|begins?)\s+",
            r"(?:[\w'-]+\s+)*(?:on|with|using)\s+(?:[\w'-]+\s+)*$",
        ))
        .unwrap()
    });
    static LEADING_MODIFIERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:\w+ly|also|already|always|even|ever|first|just|never|often|once|only|",
            r"perhaps|sometimes|still|then|yet|in\s+turn|at\s+first)(?:\s+|$))+$",
        ))
        .unwrap()
    });
    static PLACEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:(?:(?:should|must|shall|will|can|could|may|needs? to|has to)\s+",
            r"(?:not\s+)?(?:end|close|finish|open|start|begin))|",
            r"ends|closes|finishes|opens|starts|begins)\s+",
            r"(?:(?:each|every|all|the|a|our)\s+)?(?:chapters?|episodes?|scenes?|novel|book|story)\b|",
            r"\b(?:(?:should|must|shall|will|can|could|may)\s+(?:not\s+)?",
            r"(?:be|go|belong|appear)|belongs|goes|appears|comes|is)\s+",
            r"(?:right\s+)?(?:at|near)\s+(?:the\s+)?(?:start|end|opening|close|beginning)\b",
        ))
        .unwrap()
    });
    let Some(relative) = RELATIVE.find(suffix) else {
        return suffix;
    };
    if PRECEDING_PLACEMENT.is_match(prefix) {
        return "";
    }
    let description = &suffix[relative.end()..];
    PLACEMENT
        .find_iter(description)
        .find_map(|predicate| {
            let before = description[..predicate.start()].trim_end();
            let previous = before.split_whitespace().next_back()?;
            (!LEADING_MODIFIERS.is_match(before)
                && !matches!(
                    previous,
                    "who" | "what" | "which" | "where" | "when" | "how" | "whether"
                ))
            .then_some(&description[before.len()..])
        })
        .unwrap_or("")
}

fn applies_to_ending(prefix: &str, beat: &str, suffix: &str, negated: bool) -> bool {
    let distance = |re: &Regex| {
        re.find_iter(prefix)
            .last()
            .map(|token| prefix.len() - token.end())
            .into_iter()
            .chain(re.is_match(beat).then_some(0))
            .chain(re.find(suffix).map(|token| token.start()))
            .min()
    };
    let end = distance(&ENDING);
    if let Some(opening) = distance(&OPENING) {
        return end.is_some_and(|d| d < opening);
    }
    end.is_some()
        || beat.starts_with("cliffhang")
        || (beat.starts_with("hook")
            && (negated
                || beat == "hooks"
                || (prefix.trim().is_empty() && suffix.trim().is_empty())
                || prefix.trim_end().ends_with("use a")))
}

impl ClauseIntent {
    fn observe_clause(&mut self, text: &str, ending_field: bool) {
        // A feature mentioned only in the description of an avoided event
        // is not a project-wide style request or a project-wide rejection.
        let text = EMBEDDED_WHERE
            .captures(text)
            .and_then(|parts| parts.get(1))
            .map_or(text, |description| &text[..description.start()]);
        static COMEDY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:comedy|comedic|funny|raunchy|laughs?|satire|farce|rom-?com|slapstick|hilarious|hilarity|absurd(?:ist)?|humou?r(?:ous)?)\b").unwrap()
        });
        static PACE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:punchy|snappy|fast[ -]pac(?:ing|e|ed)|pac(?:ing|e) (?:(?:is|must be|should be) )?fast|pageturners?)\b").unwrap()
        });
        static BEAT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:hooks?|cliffhangers?|quiet|reflective|resolution)\b").unwrap()
        });
        static BEAT_LOCATION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^\s+(?:at|near)\s+(?:(?:chapter|episode|scene)\s+(?:openings?|endings?)|",
                r"(?:the\s+)?(?:start|opening|beginning|end|ending|close)",
                r"(?:\s+of\s+(?:(?:each|every|all|the|a|our)\s+)?",
                r"(?:chapters?|episodes?|scenes?|novel|book|story))?)\b",
            ))
            .unwrap()
        });
        for at in COMEDY.find_iter(text) {
            let negated = negative(text, at);
            if !negated
                && at.as_str().starts_with("hum")
                && is_qualified_tonal_humor(text, at.start())
            {
                continue;
            }
            self.comedy.observe(negated);
        }
        for at in PACE.find_iter(text) {
            if !local_pace(text, at) {
                self.pace.observe(negative(text, at));
            }
        }
        for at in BEAT.find_iter(text) {
            let prefix = &text[..at.start()];
            let suffix = ending_suffix(prefix, &text[at.end()..]);
            // A location can separate a beat from its main predicate. Keep
            // the location for placement and look past it for rejection.
            let after_location = BEAT_LOCATION
                .find(suffix)
                .map_or(suffix, |location| &suffix[location.end()..]);
            let negated = negative_at(text, at.start(), after_location);
            if !ending_field && !applies_to_ending(prefix, at.as_str(), suffix, negated) {
                continue;
            }
            if at.as_str().starts_with("hook") || at.as_str().starts_with("cliffhang") {
                self.hooks.observe(negated || text.contains("not every"));
            } else if !negated {
                self.hooks.declined = true;
            }
        }
        // These descriptors already feed the genre-specific scanner checks.
        // Interpret a prohibition as negative evidence for the same feature.
        macro_rules! feature {
            ($field:ident, $pattern:literal) => {{
                static RE: LazyLock<Regex> =
                    LazyLock::new(|| Regex::new(concat!(r"\b(?:", $pattern, r")\b")).unwrap());
                for at in RE.find_iter(text) {
                    self.$field.observe(negative(text, at));
                }
            }};
        }
        feature!(
            progression,
            "progression|cultivation|leveling|power[ -]fantasy|ascension|rank[ -]up|advancement|breakthroughs?|zero to hero"
        );
        feature!(
            litrpg,
            "lit-?rpg|game-?lit|stat sheets?|status windows?|skill trees?|gacha|system apocalypse|dungeon core|level[ -]up"
        );
        feature!(
            scifi,
            "sci-?fi|science fiction|cyberpunk|space opera|hard sf|mecha|starships?|orbital|cybernetic|post-human"
        );
        feature!(
            explicit,
            "nsfw|erotica|erotic|explicit|smut|porn|spice|spicy|harem|steamy"
        );
        feature!(
            serial,
            "web ?novel|web ?series|webserial|serial|episodic|royal road|patreon"
        );
        feature!(
            literary,
            "literary|prestige|prose poem|contemplative|meditative|elegiac|lyrical"
        );
        static CLOSED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:fade[ -]to[ -]black|closed[ -]door|clean romance)\b").unwrap()
        });
        if CLOSED.find_iter(text).any(|at| !negative(text, at)) {
            self.explicit.declined = true;
        }
    }
}

// Prior-work comparisons can supply context without imposing a constraint
// on this project. Require both a named prior work and past tense. Keep
// current instructions, including a ban the author says still holds.
static PRIOR_WORK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:last|previous|prior|earlier|former) (?:novel|book|draft|project|story|manuscript|version)\b").unwrap()
});

fn after_prior_work_context<'a>(item: &'a str, work: regex::Match<'_>) -> Option<&'a str> {
    static INTRODUCTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:in|for|during|on)\s+(?:(?:my|our|the|his|her|their|your)\s+)?$").unwrap()
    });
    static AFTER_POSSESSIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"\s+(?:i|we|they|he|she|you|{REQUEST_LEAD})\s+\S")).unwrap()
    });
    static LOCATION_HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:drafts?|revisions?|rewrites?|versions?|edits?|cuts?|parts?|chapters?|",
            r"episodes?|sections?|scenes?|acts?|prologues?|epilogues?|openings?|endings?)\s+",
            r"(?:(?:\d+|[ivxlcdm]+)\s+)?",
        ))
        .unwrap()
    });
    if !INTRODUCTION.is_match(&item[..work.start()]) {
        return None;
    }
    let tail = &item[work.end()..];
    Some(if let Some(possessive) = tail.strip_prefix("'s ") {
        let person = AFTER_POSSESSIVE.find(possessive);
        let before_person = &possessive[..person.map_or(possessive.len(), |m| m.start())];
        // A section or revision can finish the location before a noun-led
        // assertion. Check before any later personal clause, which may just
        // supply a reason for the assertion.
        LOCATION_HEAD
            .find_iter(before_person)
            .find(|head| has_main_predicate(&before_person[head.end()..]))
            .map(|head| &possessive[head.end()..])
            .or_else(|| has_main_predicate(before_person).then_some(possessive))
            .or_else(|| person.map(|start| possessive[start.start()..].trim_start()))
            .unwrap_or("")
    } else {
        tail.trim_start()
    })
}

fn describes_prior_work(item: &str, heading: &str, prior_location: bool) -> bool {
    static PAST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:was|were|had|used|featured|included|forbade)\b").unwrap()
    });
    static CURRENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:still|now|this|current|remains?|must|should|keep|make|use|prefer|want|require)\b").unwrap()
    });
    // "Cut" is both past and present. Only the main subject's action
    // describes prior work. An object such as "the comedy I cut" can
    // belong to a new request.
    static PAST_CUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:i|we|they) cut\b").unwrap());
    prior_location
        && (PAST.is_match(item) || PAST_CUT.is_match(heading))
        && !CURRENT.is_match(item)
        && !REQUEST_START.is_match(heading)
}

fn has_subordinate_predicate(prefix: &str) -> bool {
    static INTRODUCER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:where|when|whenever|while|if|unless|until|because|that|who|which|as|before|after)\b").unwrap()
    });
    // Before a proposed outer coordinator, look for a subject and a verb.
    // A pronoun or a plural/collective subject can take a bare verb, while
    // an auxiliary also gives evidence of a predicate after a noun phrase.
    static SUBJECT_AND_VERB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:i|we|you|they|he|she|it|someone|anyone|everyone|nobody)\s+|",
            r"(?:(?:the|our|their|his|her|my|your)\s+)?(?:[\w-]+s|cast|crew|staff|people)\s+)",
            r"(?P<verb>\p{L}[\w'-]*)\b",
        ))
        .unwrap()
    });
    static AUXILIARY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\S+(?:\s+[\w'-]+)*?\s+(?:is|are|was|were|will|would|shall|should|can|could|must|did|does|had|has)\b").unwrap()
    });
    static INFLECTED_PREDICATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:the|a|an|my|our|his|her|their)\s+)?[\w-]+\s+\p{L}+(?:s|ed)\b").unwrap()
    });
    static OBJECT_START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?:(?:and|or) )?(?:(?:do not|never) )?(?:{})(?:\s+\w+ly)*$",
            *ACTION_VERBS
        ))
        .unwrap()
    });
    INTRODUCER.find_iter(prefix).any(|marker| {
        let tail = prefix[marker.end()..].trim_start();
        // In a subject relative, the relative itself supplies the subject.
        // When "that" immediately fills an object slot it can be a determiner.
        let host = prefix[..marker.start()].trim();
        let relative_subject = matches!(marker.as_str(), "who" | "which")
            || (marker.as_str() == "that"
                && !OBJECT_START.is_match(host)
                && host.split_whitespace().next_back().is_some_and(|last| {
                    !matches!(
                        last,
                        "at" | "as"
                            | "by"
                            | "for"
                            | "from"
                            | "in"
                            | "like"
                            | "of"
                            | "on"
                            | "to"
                            | "with"
                    )
                }));
        if relative_subject && !tail.is_empty() {
            return true;
        }
        AUXILIARY.is_match(tail)
            || (matches!(
                marker.as_str(),
                "where" | "when" | "whenever" | "while" | "if" | "unless" | "because"
            ) && INFLECTED_PREDICATE.is_match(tail))
            || SUBJECT_AND_VERB.captures(tail).is_some_and(|parts| {
                !matches!(
                    &parts["verb"],
                    "a" | "an"
                        | "the"
                        | "and"
                        | "or"
                        | "at"
                        | "by"
                        | "for"
                        | "from"
                        | "in"
                        | "of"
                        | "on"
                        | "to"
                        | "with"
                )
            })
    })
}

fn coordinated_actions(item: &str) -> impl Iterator<Item = (usize, usize)> {
    static COORDINATOR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"\b(?:and|or)\s+({})\b", *ACTION_VERBS)).unwrap());
    let mut start = 0;
    COORDINATOR.captures_iter(item).map_while(move |parts| {
        let end = parts.get(0).unwrap().start();
        if has_subordinate_predicate(&item[start..end]) {
            return None;
        }
        start = parts.get(1).unwrap().start();
        Some((end, start))
    })
}

fn observe_prohibited_actions(intent: &mut ClauseIntent, item: &str, ending_field: bool) {
    // Each action shares the auxiliary but has its own direction. Carrying
    // a removal verb into the next action would reverse that action's polarity.
    let mut start = 0;
    for (end, next) in coordinated_actions(item).chain(std::iter::once((item.len(), item.len()))) {
        let action = item[start..end].trim();
        if !action.is_empty() {
            intent.observe_clause(&format!("do not {action}"), ending_field);
        }
        start = next;
    }
}

fn has_main_predicate(text: &str) -> bool {
    static PREDICATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^[\w'-]+(?:[ \t]+[\w'-]+)*?[ \t]+(?:is|are|was|were|shall|must|should|needs?|remains?)\b",
        )
        .unwrap()
    });
    let Some(predicate) = PREDICATE.find(text) else {
        return false;
    };
    if !has_subordinate_predicate(predicate.as_str()) {
        return true;
    }
    // A relative can complete the subject before the author's main modal:
    // "the ending that follows the siege should have hooks".
    static RELATIVE_HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(?:that|who|which)[ \t]+(?:(?:[\w'-]+ly|always|still|often|ever|never|not)[ \t]+)*",
        )
        .unwrap()
    });
    static RELATIVE_VERB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?:is|are|was|were|have|had|do|did|can|could|may|might|will|would|shall|should|must|{}|\p{{L}}+(?:s|ed))\b",
            *ACTION_VERBS
        ))
        .unwrap()
    });
    static MAIN_MODAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:should|must|shall)\b").unwrap());
    let Some(relative) = RELATIVE_HEAD.find(predicate.as_str()) else {
        return false;
    };
    let tail = &text[relative.end()..];
    let Some(verb) = RELATIVE_VERB.find(tail) else {
        return false;
    };
    let tail = &tail[verb.end()..];
    MAIN_MODAL
        .find(tail)
        .is_some_and(|modal| !has_subordinate_predicate(&tail[..modal.end()]))
}

fn split_coordinated_directions(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for clause in CLAUSE.split(text) {
        append_coordinated_directions(clause, &mut output);
        output.push('.');
    }
    output
}

fn append_coordinated_directions(text: &str, output: &mut String) {
    static LINK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:(and)[ \t]+(?:(instead)[ \t]+)?|or[ \t]+)").unwrap());
    static ACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^(?P<lead>(?:(?:{REQUEST_LEAD}|i|we)[ \t]+)?(?:(?:do not|never) )?)(?:{})\b",
            *ACTION_VERBS
        ))
        .unwrap()
    });
    static INSTEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\binstead\b").unwrap());

    let mut start = 0;
    let mut links = LINK.captures_iter(text).peekable();
    let mut candidates = std::iter::from_fn(|| {
        while let Some(parts) = links.next() {
            if parts.get(1).is_none() {
                continue;
            }
            let link = parts.get(0).unwrap();
            // An action or subject starts immediately after this coordinator.
            // Search for its predicate only as far as the next list item.
            let head_end = links
                .peek()
                .map_or(text.len(), |next| next.get(0).unwrap().start());
            let head = text[link.end()..head_end].split(',').next().unwrap();
            let lead = ACTION.captures(head).and_then(|action| action.name("lead"));
            let explicit = EXPLICIT_REQUEST.is_match(head);
            let predicate = !head.starts_with("still ") && has_main_predicate(head);
            if lead.is_some() || explicit || predicate {
                return Some((link, parts.get(2).is_some(), lead, explicit));
            }
        }
        None
    })
    .peekable();
    while let Some((link, instead_first, action_lead, explicit)) = candidates.next() {
        let before = text[start..link.start()].trim();
        let item_before = before.rsplit(',').next().unwrap().trim();
        let has_action = action_lead.is_some() || explicit;
        if !has_action
            && !NEGATIVE_LIST.is_match(before)
            && !REQUEST_START.is_match(before)
            && !EXPLICIT_REQUEST.is_match(before)
            && !has_main_predicate(item_before)
        {
            // The nouns on both sides can share a single predicate.
            continue;
        }
        // A replacement marker belongs to its own action, including any
        // coordinated nouns. It cannot reach back across another request.
        let action_end = candidates.peek().map_or(text.len(), |next| next.0.start());
        let action = text[link.end()..action_end].split(',').next().unwrap();
        let replacement = instead_first
            || (has_action
                && INSTEAD
                    .find(action)
                    .is_some_and(|marker| !has_subordinate_predicate(&action[..marker.start()])));
        // Bare verbs in one prohibition can share the auxiliary before the
        // first verb. A relative predicate still belongs to its own subject.
        let shared = action_lead.is_some_and(|lead| lead.is_empty())
            && before.starts_with("do not ")
            && (!before.contains(',')
                || before
                    .strip_suffix(',')
                    .and_then(|items| items.rsplit_once(','))
                    .is_some_and(|(_, preceding)| {
                        REQUEST_START.is_match(preceding.trim())
                            && !EXPLICIT_REQUEST.is_match(preceding.trim())
                    }));
        if (!explicit && EMBEDDED_WHERE.is_match(item_before))
            || (shared && !replacement)
            || (replacement && !explicit && has_subordinate_predicate(item_before))
        {
            continue;
        }

        output.push_str(&text[start..link.start()]);
        if has_action && before.ends_with(',') {
            // Retain the coordinator of a preceding negative noun list.
            output.push_str("and");
        }
        output.push('.');
        start = link.end();
    }
    output.push_str(&text[start..]);
}

fn collect_intent(text: &str, ending_field: bool) -> ClauseIntent {
    // Keep this compound intact so "page" cannot scope the entire
    // direction to a single page. Other page references still count.
    static PAGE_TURNER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bpage[ -]turners?\b").unwrap());
    let normalized = PAGE_TURNER
        .replace_all(text, "pageturner")
        .replace(['’', '‘'], "'")
        .replace("no:", "no ")
        .replace("avoid:", "avoid ")
        .replace("instead of ", ".avoid ")
        .replace("rather than ", ".avoid ");
    // Expand contractions before removing the additive "not only" marker.
    static NEGATIVE_AUXILIARY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(is|are|was|were|do|does|did|have|has|had|could|should|would|must|need|might)n't\b",
        )
        .unwrap()
    });
    // "Don't cut only X" extends the action to another object. In
    // "don't cut the only X", only modifies X and the prohibition stands.
    static ADDITIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"\bnot[ \t]+(?:((?:{})[ \t]+))?only[ \t]+",
            *ACTION_VERBS
        ))
        .unwrap()
    });
    let normalized = NEGATIVE_AUXILIARY.replace_all(&normalized, "$1 not");
    let normalized = ADDITIVE.replace_all(&normalized, "$1");
    // A paired comma around a hook description does not split the direction.
    static PARENTHETICAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(hooks?|cliffhangers?),[ \t]+((?:that|which)[ \t]+[^,.;!?—–\n]+),[ \t]+")
            .unwrap()
    });
    let normalized = PARENTHETICAL.replace_all(&normalized, "$1 $2 ");
    let mut intent = ClauseIntent::default();
    let normalized = split_coordinated_directions(&normalized);
    // Keep comma-separated modifiers attached to their noun. Other comma
    // boundaries continue to separate requests and lists of distinct items.
    static PACE_PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b((?:punchy|snappy|fast[ -]paced)(?:,[ \t]+[\w-]+)*?),[ \t]+",
            r"(?:(?:and|or)[ \t]+)?(punchy|snappy|fast[ -]paced)\b",
        ))
        .unwrap()
    });
    let normalized = PACE_PAIR.replace_all(&normalized, |parts: &regex::Captures<'_>| {
        format!("{} {}", parts[1].replace(',', ""), &parts[2])
    });
    for clause in CLAUSE.split(&normalized) {
        // A comma alone also separates independent directions ("No gore,
        // closed-door romance"). Share a prohibition across commas only
        // where there is an explicit coordinating conjunction.
        let coordinated = clause.split_once(',').is_some_and(|(_, tail)| {
            tail.split_whitespace()
                .any(|word| matches!(word, "and" | "or"))
        });
        // In "do not add X, omit Y, or remove Z", the auxiliary governs
        // every listed action, including the final removal.
        // A choice of nouns ("keep comedy or satire") is not a list
        // of prohibited actions.
        // Only the main action in each list item can share "do not".
        // A nested "when they relax or make dinner" describes the scene.
        let shared_auxiliary = clause.trim_start().starts_with("do not ")
            && clause
                .split(',')
                .skip(1)
                .any(|item| coordinated_actions(item).next().is_some());
        let mut negative_list = false;
        let mut past_location = false;
        let mut items = clause
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .peekable();
        while let Some(item) = items.next() {
            let item = if item == "instead" || item.starts_with("instead ") {
                negative_list = false;
                item.strip_prefix("instead").unwrap().trim_start()
            } else {
                item
            };
            let work = PRIOR_WORK.find(item);
            let after_context = work.and_then(|work| after_prior_work_context(item, work));
            let heading = after_context.unwrap_or(item);
            // A leading "In my last novel," modifies the next assertion,
            // not other directions after it.
            if describes_prior_work(
                item,
                heading,
                std::mem::take(&mut past_location) || work.is_some(),
            ) {
                negative_list = false;
                continue;
            }
            let item = heading;
            if item.is_empty() {
                past_location = after_context.is_some() && items.peek().is_some();
                continue;
            }
            let independent_predicate = item.starts_with("i ")
                || item.starts_with("we ")
                || EXPLICIT_REQUEST.is_match(item)
                || has_main_predicate(item);
            if let Some(prohibited) = item.strip_prefix("do not ") {
                observe_prohibited_actions(&mut intent, prohibited, ending_field);
                negative_list = coordinated;
            } else if negative_list && shared_auxiliary && !independent_predicate {
                observe_prohibited_actions(&mut intent, item, ending_field);
            } else if negative_list && !REQUEST_START.is_match(item) && !independent_predicate {
                intent.observe_clause(&format!("avoid {item}"), ending_field);
            } else {
                intent.observe_clause(item, ending_field);
                negative_list = coordinated && NEGATIVE_LIST.is_match(item);
            }
        }
    }
    intent
}

pub(super) fn resolve(text: &str, narrator: Option<&super::NarratorVoice>) -> StyleIntent {
    let mut intent = collect_intent(text, false);
    if let Some(voice) = narrator {
        let density = voice
            .comedy_density
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if matches!(density.as_str(), "no" | "none" | "zero" | "0" | "off") {
            intent.comedy.declined = true;
        }
        let feel = voice
            .pacing_feel
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        static SLOW: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:slow|contemplative|unhurried|leisurely)\b").unwrap()
        });
        if SLOW.find_iter(&feel).any(|at| !negative(&feel, at)) {
            intent.pace.declined = true;
        }
    }
    let narrator_ending = narrator.and_then(|voice| voice.chapter_ending_style.as_deref());
    if let Some(ending) = narrator_ending.map(str::trim).filter(|s| !s.is_empty()) {
        intent.hooks = collect_intent(&ending.to_lowercase(), true).hooks;
    }
    let is_literary = intent.literary.wants()
        && !intent.comedy.wants()
        && !intent.pace.wants()
        && !intent.progression.wants()
        && !intent.litrpg.wants()
        && !intent.explicit.wants();

    StyleIntent {
        wants_comedy: intent.comedy.wants(),
        wants_fast_pacing: intent.pace.wants(),
        wants_hook_endings: intent.hooks.wants(),
        declines_hooks: intent.hooks.declined,
        wants_progression: intent.progression.wants(),
        wants_litrpg: intent.litrpg.wants(),
        wants_scifi: intent.scifi.wants(),
        wants_explicit_nsfw: intent.explicit.wants(),
        is_webseries: intent.serial.wants(),
        is_literary,
    }
}
