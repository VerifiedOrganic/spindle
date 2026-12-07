# Eval kits

## Fiction anti-slop (scanner regressions)

Phase 4 locks the twelve fiction shelves against scanner drift and false
positives. Regression cases live in `evals/anti_slop/cases.json`, and the
precision/recall evaluation corpus lives in `evals/anti_slop/corpus.json`
(160 public-domain human prose passages from Project Gutenberg documented in
`evals/anti_slop/SOURCES.md` plus 48 synthetic LLM-style positive passages).
Optional `preference_dims` are labeled editorial observations
(`present` / `absent` / `n/a`) — not a quality superiority claim.

```sh
python3 evals/anti_slop.py self-test
python3 evals/anti_slop.py drift
python3 evals/anti_slop.py regress
python3 evals/anti_slop.py report
python3 evals/anti_slop.py score
```

`self-test` validates case and corpus schemas, twelve-shelf coverage, and
`solitary_fade` stability. `drift` fails if catalog markdown, the v0 pack,
the scanner constant, and the eval manifest disagree. `regress` runs
`cargo test -p spindle-core --test antislop_eval`. `report` prints the
per-shelf precision/recall report on the corpus and enforces that every `hard`
shelf achieves precision ≥ 0.9. `score` tallies labeled dims without ranking
writing quality.

CI runs `self-test`, `drift`, and `report` on every pull request.

---

# Plan-quality evaluation kit

`evals/plan_judge.py` evaluates planning intent rather than prose. It uses a
fixed 30-brief suite: 10 greenfield new-book briefs, 10 chapter-horizon
continuations, and 10 mid-book replans/amendments, spanning single and rotating
POV, standalone/series/serial modes, and deliberate constraint conflicts.

Layer 1 applies deterministic hard gates to a candidate plan:
`schema_validity_rate`, `entity_ref_integrity`, `causality_connectivity`,
`promise_coverage`, `constraint_compliance`, and `idempotent_apply`. A plan is
not release-eligible while any hard gate fails. Layer 2 runs a blinded pairwise
rubric with two independent judge families, swapped presentation order,
per-brief bootstrap confidence intervals, position-bias reporting, and a
20-pair calibration pilot. Offline judges are deterministic fixtures: they prove
evaluation plumbing, not literary quality. The checked-in calibration labels are
synthetic and must be replaced by blinded author labels before making a live
judge-human claim.

```sh
python3 evals/plan_judge.py self-test
python3 evals/plan_judge.py gate
python3 evals/plan_judge.py judge
python3 evals/plan_judge.py calibrate
python3 evals/plan_judge.py report
```

`gate` returns non-zero when a hard gate fails. `judge` returns non-zero when the
release gate is not met (candidate wins excluding ties >= 60%, 95% interval lower
bound above 50%, no contract-fidelity regression). `calibrate` returns non-zero
below 70% judge-human agreement. `report` combines all three. To judge real
plans, pass `--plans` with a `{brief_id: {baseline: plan, candidate: plan}}`
JSON mapping. For a live run, select `--live` with `ai run OLLAMA_API_KEY -- ...`
and record model IDs, usage and elapsed time; missing credentials stop that
experiment rather than substituting a fixture.

The disposable release smoke lives in the MCP integration suite
(`phase_f_disposable_smoke_blank_project_to_scene_one_one_draft`). It creates a
temporary workspace, stages a contract without writing a project, obtains human
root acceptance, explicitly delegates chapter/scene detail, reads a real
readiness report, starts a bounded authoring run, and saves/commits scene 1.1
through the MCP tools. Fixture prose proves wiring only.

---

# Serial-fiction comparison kit

Twelve original synthetic cases compare three conditions: compact context,
Spindle’s actual context packet, and the full draft/review/revision workflow.
The long case expands to 200 chapter summaries across two books. This tests
synopsis retention; it is not a substitute for evaluating a real 200-chapter
manuscript. The cases cover delayed and reopened promises, historical knowledge,
world-rule costs, voice, quiet endings, retcons, hiatus recovery and revision.

No writing model is invoked by this script. No human ratings are supplied.
`collect` creates new `EVAL …` projects and captures context through real MCP
calls. Use a disposable workspace so fixtures do not clutter your actual books.

## Run

Start a second Spindle server with an empty model configuration and a fresh data
directory. In one terminal (replace the binary path with your local build):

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

`collect` uses setup and read tools only. The full-workflow condition needs your
intended draft/review model configuration when you generate its candidate.
Preserve captures: they include exact requests, responses and a case hash.
Interrupted collection preserves completed captures; use a new output directory
for a fresh collection. It does not remove existing fixture projects.

Generate all 36 requests in `requests.json` through the agent/model you are
comparing. Copy `candidate-template.json` to your candidate file and fill each
prose, model/version and usage field. Keep the same model version, output length,
temperature/seed (when supported) and creative instructions across conditions.
Record these settings with the results. The full workflow gets one revision;
record review and revision costs as well as the final generation. If any call’s
token count is unknown, mark the candidate’s total null rather than silently
summing an incomplete total. Host-agent calls outside Spindle require the host’s
own usage records; `get_model_usage` cannot see them.

The compact condition receives only the last three earlier summaries and the
contract. The context condition receives the actual captured packet. This is a
context-value comparison; input sizes intentionally differ. The full workflow
uses the fixture’s project and existing scene-writer tools. Use fresh fixture
projects for another run so previous candidates cannot contaminate it. Do not
release evaluation chapters.

```sh
python3 evals/serial_fiction.py blind --candidates /tmp/candidates.json --out /tmp/blind-review --seed 20260905
```

Give the reviewer **only** `reviewer-packet.json` and `ratings.json`. Keep
`private-key.json` private until the ratings are final. Its condition labels,
model identities and token figures are absent from the reviewer packet. A fixed
seed reproducibly balances the A/B/C positions across the 12 cases. Prose can
still reveal stylistic clues; blinding is not a guarantee of anonymity.

For each case, `preferred` is one label, multiple tied labels, or `[]` for no
judgment. Rate each passage’s voice and engagement from 1–5. Count concrete
continuity errors against the supplied checklist and record actual minutes
spent revising that passage if you perform that edit. Leave unmeasured fields
null. A zero is a measured zero. Use human readers for human-preference claims;
a model critic must be identified as a model critic in the accompanying record.

```sh
python3 evals/serial_fiction.py score --key /tmp/blind-review/private-key.json --ratings /tmp/blind-review/ratings.json
```

The report includes outright wins, tied top choices, fractional preference
credit, rated counts, separate craft/effort means and known/unknown usage. It
reports missing judgments and does not rank an unjudged experiment as a win.
Twelve cases are a screening set. Before changing your production writing
workflow, repeat on several real arcs and have the author judge the results.

---

# Continuity recall benchmark

`evals/continuity_recall.py` measures continuity detection recall and control
false-positive counts across two synthetic 20-chapter manuscripts
(`ashfall_expedition` and `veridian_station`, 40 chapters total with distinct
narrative events per chapter). Each manuscript is seeded twice against a
disposable `spindle-mcp` server and temporary `SPINDLE_DATA_DIR`:

1. **Unplanted control copy** — measures false positives emitted by
   `check_consistency` when no contradictions are planted.
2. **Planted copy** — plants 2 contradictions per known category per manuscript
   (14 per manuscript, 28 total across the 7 categories:
   `character_attribute`, `dead_character_acting`,
   `timeline_chronology_rewind`, `knowledge_leak_before_learned`,
   `world_rule_cost_violation`, `quantity_affordability`, and `secret_leak`),
   pairing a lexical/direct variant with a natural-prose/paraphrased variant in
   each category.

## Held-out corpus

`evals/continuity_held_out.py` is a separate, independently authored corpus for
generalization testing. It does not reuse the baseline fixture prose and does not
change the baseline or any detector. It adds two 16-chapter manuscripts in
distinct genres and voices, plants four contradictions for each of the seven
public contradiction types (28 per manuscript, 56 total), and includes near-miss
controls for negation, hypotheticals, flashbacks, dreams, quoted rumors, letters
and mentions. Secrets and knowledge are seeded through the public canonical-fact
and knowledge paths; attributes, life status, quantities, world rules and scene
clocks use their public tools.

```sh
python3 evals/continuity_recall.py held-out
python3 evals/continuity_recall.py held-out --output evals/results/continuity_recall_held_out.json
```

This mode reports per-type recall and control false positives but is not the
release baseline. The checked-in report records the current main result: 24/56
overall (42.86%), 0 control false positives, with `timeline_chronology_rewind`
8/8, `quantity_affordability` 8/8 and `world_rule_cost_violation` 8/8, while
`character_attribute`, `dead_character_acting`,
`knowledge_leak_before_learned` and `secret_leak` each returned 0/8 against
exact-phrase, cast-present natural paraphrases. Treat the held-out result as a
generalization signal, not a replacement for the baseline gate.

## Held-out-2 corpus

`evals/continuity_held_out_2.py` is a second, independently authored corpus for
grading upcoming detector changes. It was written from the seven public
contradiction categories and the MCP tool interface only, without reading
detector implementations or the first held-out corpus. It adds two new
15-chapter manuscripts in different genres and voices (a wry close-third coastal
mystery and a lyrical first-person orchard science fantasy), plants four
contradictions for each of the seven public types per manuscript (56 total), and
seeds deaths as both character state and a `life_status` fact. Clean twins of
both manuscripts measure false positives; the controls use only warning/error
findings so metadata-only info does not inflate the count.

```sh
python3 evals/continuity_recall.py held-out-2
python3 evals/continuity_recall.py held-out-2 --output evals/results/continuity_recall_held_out_2.json
```

The current main (`0a58908`, after the #76 detector generalization) result is
**16/56 localized (28.57%)**, **16/56 type-present (28.57%)**, and **0 control
warnings/errors** (2 info diagnostics). Before #76 (on `53721c8`) it was 9/56
localized and 8/56 type-present. Type-present counts only warning/error findings of a
category-specific check; localized additionally requires the planted
scene/keyword (broad checks must name the planted evidence and never count as
type-present). The gap is the target for upcoming detector work, not a release
gate. This mode leaves the baseline and first held-out corpus untouched.

## Held-out-3 corpus

`evals/continuity_held_out_3.py` is a third independently authored blind corpus
(2 manuscripts, 56 planted contradictions) runnable via:

```sh
python3 evals/continuity_recall.py held-out-3
```

## Held-out-4 corpus

`evals/continuity_held_out_4.py` (+ `evals/continuity_held_out_4_ground_truth.py`
and `evals/continuity_held_out_4_errata.json`) adds a fourth blind 2-manuscript,
16-chapter-per-manuscript benchmark (`56` frozen / `55` scored plants after one
voicemail-before-death errata exclusion) with results recorded in
`evals/results/continuity_recall_held_out_4.json` (`30/56` as frozen / `29/55`
errata-corrected deterministic detection, `+1` localized semantic-on lift):

```sh
python3 evals/continuity_recall.py held-out-4
```

## Semantic continuity & candidate snapshots (`--semantic`, `semantic_eval.py`)

`continuity_recall.py` accepts `--semantic off|shadow|on --agent-config PATH`
(and `semantic_eval.py` drives `on` vs `shadow` passes across public corpora):

```sh
python3 evals/continuity_recall.py run --semantic shadow --agent-config /path/to/agents.toml --binary target/debug/spindle-mcp
python3 evals/continuity_recall.py verify-accepted-prose --accepted-artifacts-dir /tmp/spindle-g/artifacts/artifacts --output /tmp/verify.json
python3 evals/semantic_candidate_snapshots.py --binary target/debug/spindle-mcp
```

See [`evals/semantic_candidates/README.md`](semantic_candidates/README.md) for
the 8 deterministic public candidate-selection snapshots (`baseline`, `held-out-72`,
`held-out-2`, `held-out-3` × `control`/`planted`).

## Run

```sh
cargo build -p spindle-mcp
python3 evals/continuity_recall.py self-test
python3 evals/continuity_recall.py --output evals/results/continuity_recall_baseline.json
```

To include the optional model-backed deep tier (`deep_check: true`), pass
`--deep` with a configured `review` route:

```sh
python3 evals/continuity_recall.py --deep --agent-config /path/to/spindle.toml --output /tmp/continuity_recall_deep.json
```

The checked-in deterministic baseline lives at
`evals/results/continuity_recall_baseline.json`. By default the benchmark runs
`cargo build -p spindle-mcp` and selects the debug executable, so Cargo determines
which source, build-script and embedded-asset changes require rebuilding. A newer
test-only/non-build file does not incorrectly reject a current executable.
An explicit `--binary /path/to/spindle-mcp` or `--no-build` deliberately bypasses
the build for a chosen artifact; freshness is then the caller's responsibility.
The default uses Cargo's reported executable path, honoring build configuration
without falling back to an old conventional path. `--no-build` honors
`CARGO_TARGET_DIR`. CI runs `self-test`, `continuity_recall.py`, and
`continuity_recall.py held-out` (plus `anti_slop.py self-test|drift|report`,
`prose_judge.py self-test`, `plan_judge.py self-test`, `profile_snapshot_probe.py`,
`test_*.py`, and `console_antislop_timeline.cjs`) on every pull request.

---

# Pairwise LLM-judge prose quality kit

`evals/prose_judge.py` (+ fixtures under `evals/prose_judge/`) evaluates pairwise
prose quality across a fixed suite of 30 scene briefs (`PJ01`–`PJ30` in
`evals/prose_judge/briefs.json`). The 30 briefs span six synthetic projects and
seven genres (`fantasy`, `comic fantasy`, `science fiction`, `noir mystery`,
`political intrigue`, `progression fantasy`, `gothic horror`), three POV modes
(`first_person`, `third_limited`, `close_third`), and five scene types (six
briefs each: `action`, `dialogue-heavy`, `quiet-interior`, `reveal`,
`chapter-closer`). Every brief carries the full Spindle drafter context packet
(location, in-world time anchor, hard constraints, character snapshots with
knowledge gates, prior episode summaries, previous-scene closing lines, open
promises, and rendered Markdown context).

## Offline self-test & CI-free evaluation

CI runs `python3 evals/prose_judge.py self-test` offline on every pull request:

```sh
python3 evals/prose_judge.py self-test
python3 evals/prose_judge.py check-keys
python3 evals/prose_judge.py judge --out evals/results/prose_judge_offline_baseline.json
```

`evals/prose_judge/fixture_pairs.json` supplies 30 saved `(baseline, candidate)`
pairs (22 where `candidate` is stronger, 5 where `baseline` is stronger, and 3
closely matched ties) so bidirectional discrimination, position-bias guards,
bootstrap confidence intervals, and inter-judge kappa can be verified without
network calls.

## Swapped-order double judging & multi-family judge panels

For every `(brief, judge)` pair, `prose_judge.py` runs **two independent passes**:

1. **Pass 1 (randomized order):** a seeded RNG assigns `baseline` and `candidate`
   to neutral labels `Passage 1` and `Passage 2`.
2. **Pass 2 (swapped order):** the passages are evaluated again in reversed
   order (`Passage 1` and `Passage 2` swapped).

Each pass requires a structured 7-dimension rubric (`scene_purpose_fulfilled`,
`tension_turn`, `pov_discipline`, `voice_distinctiveness`, `dialogue`,
`prose_freshness`, `continuity_with_brief` scored 1–5 with per-dimension winner
and note) plus `overall_preference` and `rationale`. If swapping presentation
order changes the judge's de-blinded winner, the pair is flagged as
order-inconsistent (`position_bias_kind`: `first_position`, `second_position`,
or `tie_flip`) and resolved to a tie rather than awarded as an outright win.

Judge panels are configured in `evals/prose_judge/judges.json` across multiple
model families and providers (`ollama`, `anthropic`, `openai-compatible`, and
`fake`). Multi-judge runs enforce at least two distinct model families and
report:

- **Win rates** (`candidate_win_rate_tie_half`, `candidate_outright_win_rate`,
  `baseline_outright_win_rate`, `tie_rate`) with **95% non-parametric bootstrap
  confidence intervals** (`n_resamples = 2000`).
- **Position-bias rate** and order-consistency rate (overall and per-judge).
- **Inter-judge agreement** (pairwise raw agreement, non-tie directional
  agreement, **Cohen's kappa**, and multi-rater **Fleiss' kappa**).

## Live evaluation & generation adapter (`ai run`)

API keys are read from environment variables only and never printed or logged.
Check key status with `ai keys ls` or `python3 evals/prose_judge.py check-keys`,
and run live calls via `ai run`:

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

You can also compare saved candidate files directly via
`--baseline /path/to/base.json --candidate /path/to/cand.json` or compare two
prompt variants from `evals/prose_judge/prompt_variants.json` in one step with
`--variant-a compact_baseline --variant-b spindle_full_context`.

### Rust packet generation bridge & multi-seed release gate G

To evaluate internal Rust `DraftingPacketV1` / `PlainTextDraftArtifactV1`
generation against the frozen legacy prompt under the same calibrated tokenizer
and native Ollama `/api/chat` context/sampling policy across multiple generation
seeds (`101,202,303`):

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

## Human calibration (~100 pairs)

`prose_judge.py` reuses and extends `serial_fiction.py blind` (`--pairwise`) so
an operator can blind and label ~100 pairs without seeing condition names,
prompt variants, or model identities:

```sh
python3 evals/prose_judge.py blind --count 100 --out /tmp/prose-calibration --seed 20261107
# Operator fills preferred ("A", "B", or ["A", "B"] for tie) in /tmp/prose-calibration/ratings.json
python3 evals/prose_judge.py calibrate \
  --key /tmp/prose-calibration/private-key.json \
  --ratings /tmp/prose-calibration/ratings.json \
  --judge-results evals/results/prose_judge_offline_baseline.json
```

`calibrate` reports raw agreement, non-tie directional agreement, Cohen's kappa
between each judge (and panel consensus) and the human rater, the 3×3 confusion
matrix, and candidate/tie preference drift relative to human labels.

### Offline critic-quality replay (`evals/critic_quality.py`)

`evals/critic_quality.py replay` replays the `critique_v1` critic, prior-draft
revision, and internal acceptance judge over saved `PlainTextDraftArtifactV1`
initial drafts from an earlier G loop run (without redrafting or running the
full 3-family judge panel):

```sh
python3 evals/critic_quality.py replay \
  --candidates /path/to/candidates_loop.json \
  --config /path/to/agents.toml \
  --db /path/to/eval.db \
  --binary /path/to/spindle-tokenizer \
  --out evals/results/drafting_critic_quality.json
```

## What this kit does and does not establish

- **What it establishes:** reproducible pairwise comparisons between two drafting
  configurations or saved candidate sets across 30 structured scene briefs,
  explicit accounting for presentation-order position bias via swapped-order
  double judging, inter-judge agreement across distinct model families, and
  quantified judge-human alignment when paired with a blinded human calibration
  set.
- **What it does NOT establish:** LLM judges are automated proxies with known
  failure modes (surface fluency bias, length sensitivity, and blind spots on
  long-horizon structural payoff). Uncalibrated LLM-judge win rates do not prove
  human reader preference or publication-grade novel quality across a full book.
  Use blinded human calibration ratings before treating proxy win-rate gains as
  validated story-quality improvements.
