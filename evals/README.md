[Spindle](../README.md) › [Docs](../docs/README.md) › Evaluations

# Evaluations

These kits measure what Spindle's checks catch and whether its context and
workflow change the prose, and they say plainly what each one doesn't prove.
Most run offline against fixtures; live runs call models you configure.

| Kit | Script | Measures | In CI |
|---|---|---|---|
| [Fiction anti-slop](#fiction-anti-slop) | `evals/anti_slop.py` | Scanner regressions, shelf drift, and per-shelf precision and recall | `self-test`, `drift`, `report` |
| [Continuity recall](#continuity-recall) | `evals/continuity_recall.py` | Recall of planted contradictions, and false positives on clean controls | `self-test`, the baseline run, `held-out` |
| [Prose judge](#prose-judge) | `evals/prose_judge.py` | Pairwise prose quality with swapped-order, multi-family judges | `self-test` |
| [Plan judge](#plan-judge) | `evals/plan_judge.py` | Planning intent: hard gates plus a blinded pairwise rubric | `self-test` |
| [Serial-fiction comparison](#serial-fiction-comparison) | `evals/serial_fiction.py` | Compact context against Spindle's packet and full workflow, rated by blinded readers | |
| [Complete-story comparison](#complete-story-comparison) | `evals/book_experiment.py`, `evals/book_judge.py` | Matched host drafts and evidence from complete blinded readings | Offline tests |

CI also runs `tools/profile_snapshot_probe.py`, the `tools/test_*.py` tests,
and `console_antislop_timeline.cjs` on every pull request; see
[CONTRIBUTING.md](../CONTRIBUTING.md#run-the-checks).

> [!NOTE]
> Live commands below read API keys from environment variables and never print
> them. They are written as `ai run OLLAMA_API_KEY -- <command>`, which runs a
> command with that variable set from a local secret store. Any other way of
> setting `OLLAMA_API_KEY` works the same. A missing key stops a live
> experiment instead of quietly substituting a fixture.

## Fiction anti-slop

This kit locks the twelve fiction shelves against scanner drift and false
positives. Regression cases are in `evals/anti_slop/cases.json`. The
precision and recall corpus, `evals/anti_slop/corpus.json`, holds 160
public-domain human passages from Project Gutenberg, documented in
`evals/anti_slop/SOURCES.md`, and 48 synthetic model-style positive passages.

```sh
python3 evals/anti_slop.py self-test
python3 evals/anti_slop.py drift
python3 evals/anti_slop.py regress
python3 evals/anti_slop.py report
python3 evals/anti_slop.py score
```

| Command | Does |
|---|---|
| `self-test` | Validates the case and corpus schemas, twelve-shelf coverage, and `solitary_fade` stability |
| `drift` | Fails if the catalog Markdown, the v0 pack, the scanner constant, and the eval manifest disagree |
| `regress` | Runs `cargo test -p spindle-core --test antislop_eval` |
| `report` | Prints per-shelf precision and recall on the corpus, and requires every `hard` shelf to reach precision of at least 0.9 |
| `score` | Tallies the optional `preference_dims` labels (`present`, `absent`, `n/a`), which are editorial observations, not a ranking of writing quality |

See [Fiction anti-slop](../docs/fiction-anti-slop.md).

## Continuity recall

`evals/continuity_recall.py` measures how many planted contradictions
`check_consistency` finds, and how many false positives it raises on clean
copies. The baseline uses two synthetic 20-chapter manuscripts,
`ashfall_expedition` and `veridian_station`, with distinct events in each of
their 40 chapters. Each is seeded twice against a disposable `spindle-mcp`
server with a temporary `SPINDLE_DATA_DIR`:

| Copy | Purpose |
|---|---|
| Unplanted control | Counts false positives from `check_consistency` when nothing is planted |
| Planted | Plants two contradictions per category per manuscript (14 each, 28 total) across seven categories, pairing a lexical, direct variant with a natural-prose paraphrase in each |

The seven categories are `character_attribute`, `dead_character_acting`,
`timeline_chronology_rewind`, `knowledge_leak_before_learned`,
`world_rule_cost_violation`, `quantity_affordability`, and `secret_leak`.

### Which scores are comparable

The deterministic runner records `scorer_version`. The default
`localized-v2` requires a matching scene or position and a compatible
warning or error. It checks structured location fields and recognized
detector message headers. In a chronology pair the second scene is the
rewind. When the report includes a verdict, only `contradiction` qualifies.
Multiple diagnostics for the same source span or an aliased detector
finding can earn one credit between them.

For held-out-2 attribute warnings without a canonical fact ID, the scorer
checks the registered predicate and canonical value. When the actor ID is
also absent, the source quote must attribute the reported observation to the
planted subject. The quote fallback recognizes supported claims with modifiers
and checks who owns the body part when the claim depends on ownership. It
requires an asserted observation in the matched clause, so a conditional
qualification or an indirect question cannot supply the observation. A
leading containment phrase can place the action in a separate narrative frame.
An attached landmark can locate the setting or the medium, so this construction
requires typed evidence for claims within that frame. A coordinated clause
can explicitly name the enclosing frame and place a direct assertion outside
it. Leaving an inner setting within the same sentence leaves any enclosing
frame in force. A description can name an enclosing work, building or
vessel. A person's possession or the subject matter of a dream can describe
the same frame. When an `of` attachment leaves the enclosure unresolved,
the fallback requires typed evidence. The fallback uses sentence-local
frames. It recognizes a self-contained conditional
aside when it finds both an antecedent predicate and a complete internal
consequence or question. An interrogative phrase can have multiple words.
Comma-delimited supplements can intervene, and unfamiliar constructions
can still require typed evidence.

Each manuscript report counts adverse quantity findings without a usable
location in `unlocated_quantity_findings`. Held-out-2 also reports the
corpus total and identifies each plant by manuscript, chapter, position
within the chapter's plant list, and contradiction type.

Use `--scorer legacy-v1` to reproduce historical results. Treat the earlier
snapshots and the figures below as historical. The
[paired rescore](results/continuity_localization_rescore.json) records
both binary hashes, the two scorer versions and reasons for changed credit.
Both `cd1a74d` and `e596c77` gave the following deterministic results.

| Corpus | Historical | Localized |
| --- | ---: | ---: |
| Baseline | 28/28 | 26/28 |
| Held-out | 54/56 | 38/56 |
| Held-out-2 | 55/56 | 53/56 |
| Held-out-3 | 26/56 | 22/56 |
| Held-out-4 with the published exclusion | 29/55 | 22/55 |

These changes measure the effect of scoring alone. For a detector comparison,
use the same checkout of this evaluator for both binaries. Run each of
`run`, `held-out`, `held-out-2`, `held-out-3` and `held-out-4` with
`--binary`, `--output` and the default deterministic localized scorer.
Write the results into separate directories as `baseline.json`,
`held-out.json`, `held-out-2.json`, `held-out-3.json` and `held-out-4.json`.

```sh
python3 evals/compare_continuity.py \
  --baseline /tmp/continuity-before --candidate /tmp/continuity-after \
  --report /tmp/continuity-comparison.json
```

The report pairs stable plant IDs and records the corpus and scorer
fingerprints, fixture counts, exclusions, evidence and control severity.
The command exits nonzero when evidence is missing or incompatible, when
a localized hit is lost, or when an additional warning or error appears on
a control. It preserves the case diff when the gate fails. Compare changes
in context, including whether the earlier warning was grounded. Control
identity uses the manuscript, check, diagnostic, typed references and
available span. Legacy diagnostics with opaque IDs and no location can
distinguish occurrences only by their counts. The
[versioned generalization comparison](results/continuity_generalization_v1.json)
records the measured case changes, including two earlier credits withdrawn
for insufficient evidence. Its strict gate reports those cases as losses.

Development fixtures live in `continuity_development.json` and run through
the built server using the deterministic MCP client. They cover secret
access, spending from recorded balances, scope-aware chronology, and
actor-specific knowledge and handedness. Run them before comparing blind
corpora.

```sh
cargo build --locked -p spindle-mcp
python3 -m unittest discover -s evals -p test_continuity_generalization.py
```

The native-unit balance check uses an opening numeric stamp for a single
matching account and one directly attributed payment in the scene. Other
mentions of the same unit can indicate an unrecorded balance change, and
multiple accounts can leave the payer's source unresolved. These cases need
human review or explicit state. The attributed dialogue lane recognizes
adjacent speaker tags with bounded manner modifiers. A quote can assert
the exact wording of a recorded negative fact, while questions and
conditions on the act of speaking leave the assertion unresolved. This
includes a proviso attached by a dash, comma or parenthesis. Past and present
speech grounded in the scene can retain a temporal modifier. A detached
conditional can describe a distinct actor's reaction, including an
observer identified by a role and a bodily action. A condition or
consequence that reopens whether the line was spoken can qualify the disclosure.
Knowledge references keep the proposition and the speech act's polarity
with the actor of its clause. A source's uncertainty can qualify the whole
report or a particular event. An imagined event can govern multiple
clauses, including when its subject is an action such as opening a door.
An overheard speech pronoun can resolve when the preceding clause names a
single foreground antecedent and supplies no competing explicit reference.
A simple predicate with a personal garment leaves the named owner as the
foreground antecedent when the possessive and speech pronoun agree.
Unresolved attribution, ambiguous paraphrases and unrecorded acquisition
can still require review.

### Run the baseline

```sh
cargo build -p spindle-mcp
python3 evals/continuity_recall.py self-test
python3 evals/continuity_recall.py --output /tmp/continuity_recall_baseline.json
```

The checked-in deterministic baseline is
`evals/results/continuity_recall_baseline.json`. To include the optional
model-backed deep tier (`deep_check: true`), pass `--deep` with a configured
`review` route:

```sh
python3 evals/continuity_recall.py --deep --agent-config /path/to/spindle.toml --output /tmp/continuity_recall_deep.json
```

By default the benchmark runs `cargo build -p spindle-mcp` and uses the debug
executable Cargo reports, so Cargo decides which source, build-script, and
embedded-asset changes need a rebuild, and a newer test-only file doesn't
wrongly reject a current executable. It honors the build configuration and
never falls back to an old conventional path. An explicit
`--binary /path/to/spindle-mcp` or `--no-build` skips the build for a chosen
artifact, and freshness is then up to you. `--no-build` honors
`CARGO_TARGET_DIR`.

### Held-out corpora

Each held-out corpus was written independently of the baseline fixtures and
detectors to test generalization. None of them is a release gate.

| Corpus | Script | Contents | Recorded result |
|---|---|---|---|
| `held-out` | `evals/continuity_held_out.py` | Two 16-chapter manuscripts in distinct genres and voices, four plants for each of the seven types (56 total), and near-miss controls for negation, hypotheticals, flashbacks, dreams, quoted rumors, letters, and mentions | 24/56 (42.86%), 0 control false positives |
| `held-out-2` | `evals/continuity_held_out_2.py` | Two 15-chapter manuscripts (a wry close-third coastal mystery and a lyrical first-person orchard science fantasy), 56 plants, deaths seeded as character state and a `life_status` fact, and clean twins | 16/56 localized and 16/56 type-present (28.57%), 0 control warnings or errors, 2 info diagnostics |
| `held-out-3` | `evals/continuity_held_out_3.py` | A third blind corpus: two manuscripts, 56 plants | |
| `held-out-4` | `evals/continuity_held_out_4.py`, with `evals/continuity_held_out_4_ground_truth.py` and `evals/continuity_held_out_4_errata.json` | A fourth blind corpus: two 16-chapter manuscripts, 56 frozen plants, 55 scored after one voicemail-before-death errata exclusion | 30/56 frozen, 29/55 errata-corrected deterministic, `+1` localized semantic-on lift, in `evals/results/continuity_recall_held_out_4.json` |

```sh
python3 evals/continuity_recall.py held-out
python3 evals/continuity_recall.py held-out --output /tmp/continuity_recall_held_out.json
python3 evals/continuity_recall.py held-out-2
python3 evals/continuity_recall.py held-out-2 --output /tmp/continuity_recall_held_out_2.json
python3 evals/continuity_recall.py held-out-3
python3 evals/continuity_recall.py held-out-4
```

In `held-out`, secrets and knowledge are seeded through the public
canonical-fact and knowledge paths, and attributes, life status, quantities,
world rules, and scene clocks through their public tools. Its recorded result
breaks down as `timeline_chronology_rewind`, `quantity_affordability`, and
`world_rule_cost_violation` at 8/8 each, while `character_attribute`,
`dead_character_acting`, `knowledge_leak_before_learned`, and `secret_leak`
each scored 0/8 against exact-phrase, cast-present natural paraphrases.

`held-out-2` was written from the seven public categories and the MCP tool
interface only, without reading detector code or the first held-out corpus.
Its controls count only warning and error findings, so info-level metadata
doesn't inflate them. A plant is type-present when a category-specific check
raises a warning or error; localized also requires the planted scene or
keyword, and broad checks must name the planted evidence and never count as
type-present. The recorded result is from commit `0a58908`, after a detector
generalization change; before it, at `53721c8`, the score was 9/56 localized
and 8/56 type-present. The remaining gap is the target for detector work.

### Semantic continuity

`continuity_recall.py` accepts `--semantic off|shadow|on --agent-config PATH`,
and `semantic_eval.py` drives `on` and `shadow` passes across the public
corpora:

```sh
python3 evals/continuity_recall.py run --semantic shadow --agent-config /path/to/agents.toml --binary target/debug/spindle-mcp
python3 evals/continuity_recall.py verify-accepted-prose --accepted-artifacts-dir /tmp/spindle-g/artifacts/artifacts --output /tmp/verify.json
python3 evals/semantic_candidate_snapshots.py --binary target/debug/spindle-mcp
```

[`evals/semantic_candidates/README.md`](semantic_candidates/README.md)
describes the eight deterministic public candidate-selection snapshots
(`baseline`, `held-out-72`, `held-out-2`, and `held-out-3`, each as `control`
and `planted`). See also
[Tool profiles](../docs/tool-profiles.md#semantic-continuity-evaluation).

## Prose judge

`evals/prose_judge.py`, with fixtures under `evals/prose_judge/`, compares
prose quality pairwise across 30 fixed scene briefs (`PJ01` to `PJ30` in
`evals/prose_judge/briefs.json`). They span six synthetic projects; seven
genres (`fantasy`, `comic fantasy`, `science fiction`, `noir mystery`,
`political intrigue`, `progression fantasy`, `gothic horror`); three POV modes
(`first_person`, `third_limited`, `close_third`); and five scene types, six
briefs each (`action`, `dialogue-heavy`, `quiet-interior`, `reveal`,
`chapter-closer`). Every brief carries the full Spindle drafting context
packet: location, in-world time anchor, hard constraints, character snapshots
with knowledge gates, prior episode summaries, the previous scene's closing
lines, open promises, and the rendered Markdown context.

### Offline

```sh
python3 evals/prose_judge.py self-test
python3 evals/prose_judge.py check-keys
python3 evals/prose_judge.py judge --out evals/results/prose_judge_offline_baseline.json
```

`evals/prose_judge/fixture_pairs.json` supplies 30 saved
`(baseline, candidate)` pairs: 22 where the candidate is stronger, 5 where the
baseline is, and 3 close ties. They verify two-way discrimination, the
position-bias guards, bootstrap confidence intervals, and inter-judge kappa
with no network calls.

### How judging works

Every brief and judge pair gets two independent passes. In the first, a seeded
random generator assigns `baseline` and `candidate` to the neutral labels
`Passage 1` and `Passage 2`. In the second, the order is swapped.

Each pass returns a seven-dimension rubric (`scene_purpose_fulfilled`,
`tension_turn`, `pov_discipline`, `voice_distinctiveness`, `dialogue`,
`prose_freshness`, `continuity_with_brief`), each scored 1 to 5 with a
per-dimension winner and note, plus `overall_preference` and `rationale`. If
swapping the order changes the de-blinded winner, the pair is flagged as
order-inconsistent (`position_bias_kind`: `first_position`,
`second_position`, or `tie_flip`) and counted as a tie, not a win.

Judge panels are configured in `evals/prose_judge/judges.json` across model
families and providers (`ollama`, `anthropic`, `openai-compatible`, and
`fake`). Multi-judge runs require at least two distinct model families and
report:

- win rates (`candidate_win_rate_tie_half`, `candidate_outright_win_rate`,
  `baseline_outright_win_rate`, `tie_rate`) with 95% non-parametric bootstrap
  confidence intervals (`n_resamples = 2000`);
- position-bias and order-consistency rates, overall and per judge;
- inter-judge agreement: pairwise raw agreement, non-tie directional
  agreement, Cohen's kappa, and multi-rater Fleiss' kappa.

### Live runs

Check key status with `python3 evals/prose_judge.py check-keys` (or
`ai keys ls`), then:

```sh
# Generate candidate outputs for two prompt variants end-to-end:
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py generate \
  --variant compact_baseline --condition baseline --limit 5 --out /tmp/base.json
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py generate \
  --variant spindle_full_context --condition candidate --limit 5 --out /tmp/cand.json

# Run live multi-family Ollama Cloud judges (zhipu-glm, deepseek, google-gemma):
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py judge \
  --live --limit 5 --out evals/results/prose_judge_live_ollama_smoke.json
```

To compare saved candidate files, pass
`--baseline /path/to/base.json --candidate /path/to/cand.json`. To compare two
prompt variants from `evals/prose_judge/prompt_variants.json` in one step, pass
`--variant-a compact_baseline --variant-b spindle_full_context`.

### Rust packet generation and the multi-seed gate G

This compares internal Rust `DraftingPacketV1` and `PlainTextDraftArtifactV1`
generation with the frozen legacy prompt, under the same calibrated tokenizer
and native Ollama `/api/chat` context and sampling policy, across generation
seeds `101,202,303`:

```sh
cargo build -p spindle-adapters --bin spindle-tokenizer -p spindle-mcp

# Generate 90 packet candidates (30 briefs × 3 seeds) via SqliteSpindleService::draft_packet_to_artifact:
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py generate \
  --variant drafting_packet_v1 --condition candidate --provider rust-bridge \
  --rust-config /path/to/agents.toml --rust-db /tmp/spindle-g/eval.db \
  --artifact-dir /tmp/spindle-g/artifacts --generation-seeds 101,202,303 \
  --out /tmp/spindle-g/candidates_packet_v1.json

# Generate 90 frozen legacy baseline candidates via ModelRouter::draft_eval_messages:
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py generate \
  --variant spindle_full_context --condition baseline --provider rust-bridge \
  --rust-config /path/to/agents.toml --rust-db /tmp/spindle-g/eval_legacy.db \
  --artifact-dir /tmp/spindle-g/artifacts_legacy --generation-seeds 101,202,303 \
  --out /tmp/spindle-g/candidates_legacy_full_context.json

# Run multi-family swapped-order double judging with 95% cluster-bootstrap CIs by brief:
ai run OLLAMA_API_KEY -- python3 evals/prose_judge.py judge \
  --live --baseline /tmp/spindle-g/candidates_legacy_full_context.json \
  --candidate /tmp/spindle-g/candidates_packet_v1.json \
  --out evals/results/prose_judge_packet_v1_g_live.json

# Verify continuity recall (C) + generated-accepted-prose continuity fixture across all 90 artifacts:
python3 evals/continuity_recall.py \
  --accepted-artifacts-dir /tmp/spindle-g/artifacts/artifacts \
  --output /tmp/spindle-g/continuity_recall_with_accepted_prose.json
```

### Human calibration

`prose_judge.py` reuses and extends `serial_fiction.py blind` (`--pairwise`),
so you can blind and label about 100 pairs without seeing condition names,
prompt variants, or model identities:

```sh
python3 evals/prose_judge.py blind --count 100 --out /tmp/prose-calibration --seed 20261107
# Operator fills preferred ("A", "B", or ["A", "B"] for tie) in /tmp/prose-calibration/ratings.json
python3 evals/prose_judge.py calibrate \
  --key /tmp/prose-calibration/private-key.json \
  --ratings /tmp/prose-calibration/ratings.json \
  --judge-results evals/results/prose_judge_offline_baseline.json
```

`calibrate` reports raw agreement, non-tie directional agreement, Cohen's
kappa between each judge (and the panel consensus) and the human rater, the
3×3 confusion matrix, and candidate and tie preference drift against the human
labels.

### Critic replay

`evals/critic_quality.py replay` replays the `critique_v1` critic, the
prior-draft revision, and the internal acceptance judge over saved
`PlainTextDraftArtifactV1` first drafts from an earlier gate G loop run,
without redrafting or running the full three-family judge panel:

```sh
python3 evals/critic_quality.py replay \
  --candidates /path/to/candidates_loop.json \
  --config /path/to/agents.toml \
  --db /path/to/eval.db \
  --binary /path/to/spindle-tokenizer \
  --out evals/results/drafting_critic_quality.json
```

### What the prose judge does and doesn't establish

It establishes reproducible pairwise comparisons between two drafting
configurations or saved candidate sets across 30 structured briefs, with
position bias accounted for by swapped-order judging, agreement measured
across distinct model families, and judge-human alignment quantified when
paired with a blinded human calibration set.

It does not establish reader preference. Model judges are automated proxies
with known failure modes: surface fluency bias, length sensitivity, and blind
spots on long-range structural payoff. Uncalibrated win rates don't prove human
preference or publication-grade quality across a whole book. Use blinded human
calibration before treating proxy gains as real story-quality improvements.

## Plan judge

`evals/plan_judge.py` evaluates planning intent rather than prose, over a
fixed 30-brief suite: 10 new-book briefs, 10 chapter-horizon continuations, and
10 mid-book replans or amendments. They span single and rotating POV,
standalone, series, and serial modes, and deliberate constraint conflicts.

| Layer | What it checks |
|---|---|
| 1. Hard gates | `schema_validity_rate`, `entity_ref_integrity`, `causality_connectivity`, `promise_coverage`, `constraint_compliance`, and `idempotent_apply`. A plan isn't release-eligible while any gate fails |
| 2. Pairwise rubric | Blinded, with two independent judge families, swapped presentation order, per-brief bootstrap confidence intervals, position-bias reporting, and a 20-pair calibration pilot |

```sh
python3 evals/plan_judge.py self-test
python3 evals/plan_judge.py gate
python3 evals/plan_judge.py judge
python3 evals/plan_judge.py calibrate
python3 evals/plan_judge.py report
```

| Command | Exits non-zero when |
|---|---|
| `gate` | A hard gate fails |
| `judge` | The release gate isn't met: candidate wins excluding ties of at least 60%, a 95% interval lower bound above 50%, and no contract-fidelity regression |
| `calibrate` | Judge-human agreement is below 70% |
| `report` | Any of the three above fails |

To judge real plans, pass `--plans` with a
`{brief_id: {baseline: plan, candidate: plan}}` JSON mapping. For a live run,
add `--live` under `ai run OLLAMA_API_KEY -- ...`, and record model IDs, usage,
and elapsed time.

> [!WARNING]
> The offline judges are deterministic fixtures. They prove the evaluation
> plumbing, not literary quality, and the checked-in calibration labels are
> synthetic. Replace them with blinded author labels before claiming
> judge-human agreement.

The disposable release smoke test lives in the MCP integration suite as
`phase_f_disposable_smoke_blank_project_to_scene_one_one_draft`. It creates a
temporary workspace, stages a contract without writing a project, gets human
root acceptance, explicitly delegates chapter and scene detail, reads a real
readiness report, starts a bounded authoring run, and saves and commits scene
1.1 through the MCP tools. Its fixture prose proves wiring only.

## Serial-fiction comparison

Twelve original synthetic cases compare three conditions: compact context,
Spindle's real context packet, and the full draft, review, and revision
workflow. The long case grows to 200 chapter summaries across two books; that
tests synopsis retention and doesn't substitute for a real 200-chapter
manuscript. The cases cover delayed and reopened promises, historical
knowledge, world-rule costs, voice, quiet endings, retcons, hiatus recovery,
and revision.

The script calls no writing model and supplies no human ratings. `collect`
creates new `EVAL …` projects and captures context through real MCP calls, so
use a disposable workspace to keep fixtures out of your books.

### Collect and prepare

Start a second Spindle server with an empty model config and a fresh data
directory. In one terminal, with your local build:

```sh
mkdir -p /tmp/spindle-eval-workspace
printf '' > /tmp/spindle-eval-workspace/config.toml
SPINDLE_DATA_DIR=/tmp/spindle-eval-workspace \
SPINDLE_CONFIG=/tmp/spindle-eval-workspace/config.toml \
SPINDLE_HTTP_ADDR=127.0.0.1:8940 target/debug/spindle-mcp
```

In another terminal, from this repository:

```sh
python3 evals/serial_fiction.py self-test
python3 evals/serial_fiction.py collect --server http://127.0.0.1:8940/mcp --out /tmp/serial-captures
python3 evals/serial_fiction.py prepare --captures /tmp/serial-captures/captures.json --out /tmp/serial-requests
```

`collect` uses only setup and read tools. Keep the captures: they hold the
exact requests, responses, and a case hash. An interrupted collection keeps
the captures it finished; use a new output directory for a fresh one. It
doesn't remove existing fixture projects.

### Generate candidates

Generate all 36 requests in `requests.json` with the agent or model you are
comparing. The full-workflow condition needs your intended draft and review
model configuration. Copy `candidate-template.json` to a candidate file and
fill in each prose, model and version, and usage field.

- Keep the model version, output length, temperature and seed (where
  supported), and creative instructions the same across conditions, and
  record them with the results.
- The full workflow gets one revision. Record the review and revision costs as
  well as the final generation.
- If any call's token count is unknown, set the candidate's total to null
  instead of summing an incomplete total. Calls a host agent makes outside
  Spindle need the host's own usage records, because `get_model_usage` can't
  see them.

The compact condition gets only the last three earlier summaries and the
contract; the context condition gets the captured packet. This compares the
value of context, so input sizes differ on purpose. The full workflow uses the
fixture's project and the existing scene-writer tools. Use fresh fixture
projects for each run so earlier candidates can't contaminate it, and never
release evaluation chapters.

### Blind and rate

```sh
python3 evals/serial_fiction.py blind --candidates /tmp/candidates.json --out /tmp/blind-review --seed 20260905
```

Give the reviewer only `reviewer-packet.json` and `ratings.json`, and keep
`private-key.json` private until the ratings are final. The reviewer packet
leaves out condition labels, model identities, and token figures. A fixed seed
balances the A, B, and C positions across the 12 cases reproducibly. Prose can
still give away stylistic clues, so blinding doesn't guarantee anonymity.

For each case, `preferred` is one label, several tied labels, or `[]` for no
judgment. Rate each passage's voice and engagement from 1 to 5, count concrete
continuity errors against the supplied checklist, and record the real minutes
spent revising a passage if you edit it. Leave unmeasured fields null; a zero
is a measured zero. Use human readers for claims about human preference, and
identify a model critic as a model critic in the record.

### Score

```sh
python3 evals/serial_fiction.py score --key /tmp/blind-review/private-key.json --ratings /tmp/blind-review/ratings.json
```

The report gives outright wins, tied top choices, fractional preference
credit, rated counts, separate craft and effort means, and known and unknown
usage. It reports missing judgments and never ranks an unjudged experiment as
a win. Twelve cases are a screening set: before changing your production
workflow, repeat on several real arcs and have the author judge the results.

## Complete-story comparison

Use this offline study to ask which version of a story a reader would
voluntarily keep reading. Three original fixed outlines cover a family story,
a comic mystery and speculative fiction. Each story has five chapters with one
scene per chapter. Each chapter gets one host-written draft of 450–600 words
and a `prepare_scene` budget of 6,500 tokens. The ordinary preparation can
vary with the binary and the host's earlier prose. Each version gets the same
audience, genre and complete outline, including scene purposes and chapter
turns, even if its own preparation omits a turn. The study isolates that drafting path.
It cannot measure automatic planning, whole-book editing or the effect of a
particular fix in isolation.

### Write nine short manuscripts

Use Python 3.10 or later. Keep the coordinator's directory private. Choose
three different local Spindle executables and record the release or source
commit and checksum for each. Choose a single host model and reasoning
setting for the study. The runner makes no model calls. It starts a local
MCP process in each study directory with its own project, home and empty
configuration. Use a new run directory and a unique, opaque writer ID for each
combination. The example assumes `$STUDY` exists and the other shell variables
are set to your binary path, host model, effort and writer ID.

```sh
python3 evals/book_experiment.py start "$STUDY/a-lane" \
  --binary "$BINARY" --arm a --brief lane --model "$MODEL" --effort "$EFFORT" \
  --writer-id "$WRITER" > "$STUDY/request.json"
```

Give the writer only the request. Use a fresh writer per book who cannot see
another version. Keep the same writer for its five chapters. The writer
returns a JSON object with `request_sha256`, `writer_id`, `model` and `effort`
copied from that request, plus `text` (the unheaded manuscript) and `summary`
(a short factual account of that scene). Submit the original reply unchanged.

```sh
python3 evals/book_experiment.py submit "$STUDY/a-lane" \
  --reply "$STUDY/reply.json" > "$STUDY/next.json"
```

Repeat for each next request until `complete` is true. After a lost reply,
run `python3 evals/book_experiment.py resume "$STUDY/a-lane"` to recover the
open request, retry a pending save with its original operation key or recover
a completion receipt. If setup stopped before the first request, resume
seeds a fresh isolated workspace inside the run. An interrupted manifest
export can be repeated to a new file. A changed binary or edited state fails verification.
Use the original binary to resume. Retain incomplete runs and report any
departures from the protocol. A run fails the completeness check if Spindle
reports even one stub or missing scene, a changed word count or different
text in the compiled chapter sequence.

Repeat with the briefs `lane`, `signal` and `orchard` for each arm `a`, `b`
and `c`. The run records the server identity, binary fingerprint, exact
preparations, writer requests, replies and accepted scene receipts. The
writer identity and effort are declarations. Keep independent evidence of
writer assignments and the binary-to-release mapping. The study fixes word allowances and
rounds. It cannot verify host token usage or a provider's hidden settings.

### Assign blinded readings

```sh
python3 evals/book_experiment.py manifest "$STUDY/manifest.json" \
  "$STUDY/a-lane" "$STUDY/a-signal" "$STUDY/a-orchard" \
  "$STUDY/b-lane" "$STUDY/b-signal" "$STUDY/b-orchard" \
  "$STUDY/c-lane" "$STUDY/c-signal" "$STUDY/c-orchard"
python3 evals/book_judge.py pack "$STUDY/manifest.json" "$STUDY/readings" --seed 501
```

The packer creates all three pairings per brief, each in both presentation
orders. The seed fixes assignment order. Packet and book labels are random.
Preserve the original packets and key. Give each independent reader a copy
of **one** directory under `readings/readers/` without access to siblings,
run metadata or the private key. Assign a unique pseudonymous reader ID and
use `pilot` for model readers and `human` for people. Have each reader
complete `response-template.json` separately and place the responses in a
new flat `responses` directory, one uniquely named JSON file per reading.

```sh
python3 evals/book_judge.py score "$STUDY/readings/private/key.json" "$STUDY/responses" \
  --manifest "$STUDY/manifest.json"
```

Keep the original manifest byte for byte. With `--manifest`, the scorer
checks the key and reading assignments against the original study. Without
it, the scorer can check the packet set only against its own key. Both
modes check packet identity, reported coverage and quotations against
the cited chapter. Inspect the comments as well as the totals. An authentic
quote can still support a poor interpretation. A brief earns a win for one
version only when both complete readings choose it. Report ties, order
disagreements, identical texts, missing responses and incomplete readings.
Each pairing has just three independent briefs. Do not pool votes across
orders or combine human and model readers. A small pilot on short stories
cannot establish how novel readers will respond.
