[Spindle](../README.md) › [Docs](README.md) › Fiction anti-slop

# Fiction anti-slop

Generic model prose repeats a small set of moves: contrast hinges, emotion
cocktails, outlook endings, stock bodies and eyes. Spindle's anti-slop scanner
finds those moves in scene prose by twelve stable shelf IDs, reports them on
every save, and can block an authoring run or send a scene back for a rewrite
from its beats. The moves are an editorial signal, not an authorship test.

This page is the design contract. The human catalog is
[`references/anti-slop.md`](../references/anti-slop.md), and the versioned
default pack is
[`references/anti-slop-shelf-pack.v0.toml`](../references/anti-slop-shelf-pack.v0.toml).
The scanner lives in `spindle-core` under `style/antislop/`.

## Where it runs

| Stage | What happens |
|---|---|
| Save | `save_scene_draft` scans the prose and attaches an `anti_slop` report. Soft and hard hits are advisory, and the save always succeeds while `max_revise_attempts` is `0` |
| Verify and revise | With `max_revise_attempts` at `1` or `2`, a hard shelf over its limit joins `SCENE_VERIFY_CHECKS` as an `anti_slop` finding at `warning` and fails closed. Soft hits stay advisory and are not verify findings |
| Rewrite | The scene is rewritten from its beats, at most two passes, then scanned again. Leftover hits park like other unchanged verify findings |
| Checkpoint | Under `auto_strict`, `anti_slop.hard_count != 0` blocks auto-approve. Soft-only results never become a hard finding |
| Dual-persona review | The scan report is injected. The Craft Technician must cite shelf IDs, or NONE. The Literary Critic gets a structure block that is not a BLUF, Voices, Flesch, or delve gate |
| Run journal and console | A host save's `scene_drafted` event may carry an `anti_slop` summary, and the console timeline shows it |

## Rules

These are product rules, not style preferences.

1. Fiction only. The catalog, pack, and scanner apply to scene and chapter
   prose, never to docs, commit messages, research notes, or tool copy.
2. `auto_strict` requires `anti_slop.hard_count == 0`. A harness run with
   `checkpoint_policy = auto_strict` treats any hard shelf count above zero as
   a finding that blocks auto-approve, the same bar as zero findings of any
   severity. Soft counts neither satisfy nor replace this rule.
3. Soft on save, hard fails closed when verify and revise are on. On
   `save_scene_draft` or a host save, soft hits are warnings and hard hits may
   be reported but never block while `max_revise_attempts` is `0`. At `1` or
   `2`, a hard shelf over its limit fails closed on the verify and revise path,
   like other verify findings at `warning` or above. Soft stays advisory.
4. Genre and style profiles may disable or soften shelves. An applied style
   profile, `ReaderContract.style_notes`, or a `style` world rule can disable a
   shelf, keep it soft, or explicitly promote a soft shelf. Otherwise the pack
   defaults apply, and `said_bookism` is never hard unless a profile promotes
   it.
5. Rewrite from beats, one or two passes at most. Skills and rewrite helpers go
   back to the scene beat instead of swapping synonyms in the flagged sentence
   ("humanizing"). Budget one or two rewrites per flagged stretch.

## Shelves

There are twelve shelves. Skills must not claim a "100+" pattern list;
`skills/scene-writer/SKILL.md` points at this catalog by shelf ID, and the
authoring supervisor doesn't repeat that claim either.

Hard shelves count toward `anti_slop.hard_count`:

| ID | Default limit |
| --- | --- |
| `contrast_not_x_but_y` | ≤1 / chapter |
| `emotion_cocktail` | 0 |
| `fishing_ending` | 0 outlook-family closers |
| `said_bookism` | ≤2 non-`said` tags / chapter, soft-only by default |

Soft shelves are advisory clusters: `body_reactions`, `eye_department`,
`gesture_rack`, `atmosphere_prefabs`, `naming_watchlist`, `rhythm_cadence`,
`triadic_listing`, and `solitary_fade` (lived-in solitude, not a BLUF gate).
Soft shelves, including `solitary_fade` and `said_bookism` by rule, never
increase `hard_count`.

### Project overrides

`[anti_slop]` in `.spindle/config.toml` or `spindle.toml` adjusts shelves for
one project with `disable`, `soften`, and `promote_to_hard`. Empty means the
pack defaults, and `said_bookism` stays soft unless promoted. Pack defaults and
the rules above still apply. See
[Agent configuration](spindle-agent-config.md#anti-slop-overlay).

### Rolling chapter counters

Chapter-scoped quotas (`limit_scope = "chapter"`) count raw matches across
earlier scenes in the same book and chapter. If scene 1 uses the chapter's one
allowed `contrast_not_x_but_y` hinge, scene 2's next hinge is over the limit.
Scene-scoped advisory clusters, including `solitary_fade`, don't roll, and a
new chapter resets the counters.

### Learned suppressions

Style learning captures your edits. When you substantively edit the region
around a flagged hit but keep the flagged sentence span intact, Spindle stores
that shelf ID and normalized sentence span in `anti_slop_suppression` and skips
the same span on later scans. A distant edit in another paragraph, or a minor
typo fix, doesn't count, and bare marker substrings never suppress across the
branch. `spindle-core` exposes the store and apply path even when learning is
off. Suppressions never create a hard finding or promote a soft shelf.

### Experimental structural observations

With `[anti_slop] experimental_structural = true` (default `false`), the
scanner may emit StoryScope-inspired editorial notes: `theme_stated`,
`gestured_reference`, and `tidy_close`. They are not shelves, scores, or verify
findings, never increase `hard_count`, and a genre may "fail" them on purpose.

## Packet fields

These fields are filled on `SceneContextOutput` and `SceneContextEnvelope`, and
the digest also on `GetChapterBriefingOutput`. Don't invent parallel names.

### `voice_samples`

Short excerpts of on-voice prose from this project: the narrator plus named
speakers who already exist on the branch. They give drafting and
rewrite-from-beats a positive target.

Curated, branch-scoped voice anchors come first, filtered by rating. They are
saved with `save_voice_anchor` and listed with `list_voice_anchors`, in the
kinds `narrator_voice`, `character_dialogue`, `action_rhythm`,
`intimacy_chemistry`, and `system_voice`. Applied style-profile guidance
follows (`do_rules`, `prompt_snippet`, narrator notes). As with style profiles,
third-party corpora are never bulk-stored; curated anchors and packet samples
stay bounded and rating-gated.

When you edit an anchor or change examples with `set_character_voice_profile`,
check the result with `prepare_scene` at the intended rating. A reused line
can keep its earlier rating even when you change the words around it.

An apostrophe can end a quotation or mark a plural possessive. When two
marks give competing endings and the other version confirms an exact
quotation, Spindle keeps the more restrictive rating. That can withhold a
new line that shares the opening words. If both versions are ambiguous,
a possible prefix alone is insufficient to establish a match. Review the
wording yourself, especially when you paraphrase a passage. Text matching
alone cannot judge whether a rewrite suits the audience.

### `scene_negatives`

Compact "don't repeat this" examples from curated `anti_example` voice anchors,
which come first, and style-profile `avoid_rules`, with a shelf ID attached
when the note names a shelf or cocktail family. They stop the next draft from
regenerating the same cocktail, fishing closer, or eye-department stack. Each
entry is a shelf ID or anchor label plus a short line or beat note, not a list
of everything wrong with the manuscript.

### `compact_shelf_digest`

A budget-capped digest of the shelves enabled for the active genre or style
profile: ID, severity, limit, `limit_scope`, and whether the profile disabled
or softened the shelf. It goes into `get_scene_context` and
`get_chapter_briefing` so they don't ship the full catalog every call, and it
stays small enough for the token-budget trimmer. The full catalog remains at
`bible://references/anti-slop`.

### Scan results

`AntiSlopReport` appears on `SaveSceneDraftOutput` and in verification:

| Field | Meaning |
| --- | --- |
| `anti_slop.hard_count` | Count of hard shelves over limit. `auto_strict` requires `0`. |
| `anti_slop.soft_count` | Advisory cluster count. Never sufficient to fail a save. |
| `anti_slop.hits[]` | Per-hit id, severity, span, rewrite hint (`from_beats`). |

## Shelf pack schema

`references/anti-slop-shelf-pack.v0.toml` is both the v0 schema and the
checked-in default pack that `spindle-core`'s scanner and pack loader read.

| Field | v0 meaning |
| --- | --- |
| `schema_version` | Integer. `0` for this pack. |
| `pack_id` | Stable pack name (`fiction.default`). |
| `pack_version` | Semver string for the pack contents. |
| `domain` | Must be `fiction`. |
| `catalog_uri` / `catalog_path` | Human catalog pointer. |
| `policy` | Product locks as data. |
| `genre_overrides` | Array of profile overlays (empty in the base pack; overridden via `[anti_slop]` config). |
| `shelves[]` | One object per stable ID. |
| `packet_fields` | Populated packet hooks (`status = "populated"`). |

Each shelf needs `id`, `severity` (`hard` or `soft`), `default_limit` (an
integer or `advisory_cluster`), `limit_scope`, `enabled`, `rewrite`
(`from_beats`), and `matchers`, which are implemented in Rust in
`crates/spindle-core/src/style/antislop/scan.rs`.

## Genre drift scanning is separate

The twelve-shelf scanner (`crates/spindle-core/src/style/antislop/scan.rs`,
run on `save_scene_draft` and revision passes) is distinct from the genre and
style drift scanner (`StyleDirective::scan` in
`crates/spindle-core/src/style/scanner.rs`, run on `commit_scene` and
genre-intent verify checks). `StyleDirective::scan` emits `StyleDriftHit`
warnings (`declared_tone_conflict`, `contemplative_ending`,
`literary_marker_density`, and the `StyleIntent`-driven
`fade_to_black_drift`, `litrpg_stat_wall`, and `deflating_chapter_ending`)
without touching the twelve shelf IDs that `antislop_drift` and
`evals/anti_slop.py drift` lock.

## Evals, CI, and the console

| Check | What it does |
|---|---|
| Regression cases | `evals/anti_slop/cases.json` locks expected shelf IDs, severity, and `hard_count` |
| Precision gate | `evals/anti_slop/corpus.json` holds 160 public-domain Project Gutenberg passages (listed in `evals/anti_slop/SOURCES.md`) and 48 positive model-style examples across all twelve shelves. `report` and the `antislop_eval` test compute per-shelf precision and recall, and a shelf may be `hard` only with measured precision of at least 0.9. `solitary_fade` stays soft |
| Drift | The catalog headings, the pack's shelf `id`s, and `SCANNER_SHELF_IDS` must be the same twelve IDs |
| CI | Runs `self-test`, `drift`, and `report` on every pull request |
| Run journal | A host save's `scene_drafted` event may carry an `anti_slop` key with `hard_count`, `soft_count`, `hard_ids`, and `soft_ids`, and no excerpts, per [ADR 0002](adr/0002-authoring-run-event-journal.md) D3.1. The console timeline renders it |

Run the evals with
`python3 evals/anti_slop.py self-test|drift|regress|report|score`. Preference
dimensions are optional labels (`present`, `absent`, `n/a`), editorial
observations rather than a ranking of writing quality. See
[Evaluations](../evals/README.md).

## Out of scope

- Fiction gates borrowed from other contexts: BLUF, tech buzzword lists, em
  dash quotas, Flesch or grade level, detector percentages, FAQ endings, and
  "delve" as a tech gate. The catalog explains why.
- Detector scores or fail gates built from the five StoryScope questions in
  the catalog. They are editorial questions, not shelves, and a genre may
  "fail" them on purpose.
- Porting the Voices or tech gates.
- Promoting `said_bookism` to hard in the default pack.
- Bulk-storing third-party copyrighted corpora as voice samples. Only curated
  branch `VoiceAnchor` exemplars and style-profile guidance are stored.
- An in-process self-hosted sampler or FTPO loop. The `draft` route is a chat
  completion (HTTP or the built-in local stub), not a preference-pair trainer,
  so run FTPO out of band if you want it.
