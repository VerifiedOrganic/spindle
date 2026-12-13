[Spindle](../README.md) › [Docs](README.md) › Architecture

# Architecture

This is the contributor's map of Spindle's code: the crates and their
boundaries, the scene write path, the validators, the authoring loop, the
rating gate, canon and memory, and where to make a change. Read it first if
you are new to the repository; the design records in `docs/*-design.md` hold
the history and rationale. Together with the
[implementation brief](spindle-implementation-brief.md), this page is the
source of truth for the current architecture.

| Area | Sections |
|---|---|
| Foundations | [What Spindle is](#what-spindle-is), [Workspace map](#workspace-map), [Hexagonal shape](#hexagonal-shape), [Boundary audit](#boundary-audit) |
| Writing and validation | [Validators and background jobs](#validators-and-background-jobs), [Scene write path](#scene-write-path), [Drafting packet foundation](#drafting-packet-foundation), [Editorial controller](#editorial-controller-host-tasks-and-budget-ledger), [Chapter pass and line edit](#chapter-pass-line-edit-and-book-advisory) |
| Authoring and models | [The authoring-run editorial loop](#the-authoring-run-editorial-loop), [The rating-clearance chokepoint](#the-rating-clearance-chokepoint-explicit-content-offload) |
| Canon | [Independent canon extraction](#independent-canon-extraction-shadow-contracts), [Canon policy and cutover](#canon-policy-and-per-project-cutover), [Claim-vs-canon validation](#shared-claim-vs-canon-validation), [Staging and ratification](#staging-and-ratification-canon-deltas-and-plan-amendments), [Circle-of-trust secrets](#circle-of-trust-secrets), [Canonical fact lifecycle](#canonical-fact-lifecycle-invariant-evolving-conditional) |
| Memory, search, and runs | [Layered derived memory](#layered-derived-memory-and-retrieval), [Search embedding generations](#search-embedding-index-generations), [Run journal and console](#run-journal-sse-and-operator-console) |
| Checks | [Craft evaluation](#craft-evaluation-layer), [Reader-facing artifacts](#reader-facing-artifacts-spoiler-bounded), [Quantity and economy](#quantity-and-economy-continuity), [Temporal coherence](#temporal-coherence-in-scene), [Voice drift and retcons](#voice-drift-and-retcon-checks) |
| Planning | [Initial planning engine](#initial-planning-engine) |
| Reference | [Migration ledger](#migration-ledger), [Where to make changes](#where-to-make-changes), [Contributor guardrails](#contributor-guardrails), [First-hour checklist](#first-hour-onboarding-checklist), [Related docs](#related-docs) |

## What Spindle is

Spindle is a local-first MCP server for story planning, drafting, revision,
and continuity validation. The architecture centers on one rule: writing
tools must return actionable validation output without leaking storage or
transport concerns across crate boundaries.

## Core framing

Spindle treats continuity checks as a truth-oracle workflow:

1. Capture typed world and story facts in persistent records.
2. Build scene-scoped context from branch-aware data.
3. Run validator passes against scene text and metadata.
4. Surface findings directly in write-tool responses and consistency scans.
5. Expand deterministic validator coverage as those interfaces land.

## Six architecture pillars

The current architecture is easiest to reason about as six pillars.

1. Typed data over ad hoc blobs.
2. Branch-aware reads and writes as default behavior.
3. Validator framework rollout across shared context and finding contracts.
4. Thin transport layer over service-level business logic.
5. Explicit invalidation for continuity and consistency-related caches.
6. Documentation and skill prompts that match shipped interfaces.

## Workspace map

The workspace has five active crates with clear ownership boundaries.

- `crates/spindle-core`: shared models and validator contracts.
- `crates/spindle-adapters`: repository + services + model routing + guidance.
- `crates/spindle-skills`: embedded `skills/` asset packaging.
- `crates/spindle-mcp`: MCP tool/resource wiring and process entrypoint.
- `crates/spindle-harness`: operator automation over MCP for batch drafting,
  checkpoints, and resume workflows.

## Hexagonal shape

Spindle uses a pragmatic hexagonal split. Dependencies point this way:

```mermaid
flowchart LR
  mcp["spindle-mcp"] --> adapters["spindle-adapters"]
  mcp --> harness["spindle-harness"]
  mcp --> skills["spindle-skills"]
  mcp --> core["spindle-core"]
  harness --> core
  adapters --> core
  adapters --> skills
```

`spindle-core` owns public DTOs, domain value types, context-bundle contracts,
subject snapshots, and validator contracts. It must not depend on MCP,
SQLite, model-agent runtimes, filesystem layout, or embedded asset plumbing.

`spindle-adapters` owns outbound and application-service concerns: SQLite
persistence, import/export persistence, model routing, embeddings, guidance
lookup, and orchestration that combines repositories with pure formatting or
validation helpers.

`spindle-mcp` is an inbound adapter. It should parse MCP arguments, apply
session/defaulting and mutation-serialization policy, invoke service methods,
convert errors into MCP results, and expose resource/tool schemas. It should
not own story business rules, persistence query details, or public story DTOs.

`spindle-harness` is another inbound adapter, but as an operator/client over
the public MCP surface. It should not reach into repositories or SQLite.

`spindle-skills` is static embedded asset packaging only. Versioned skill
manifests and nested references are embedded at build time;
[Skill manifests](skill-manifests.md) describes dependency and profile-alignment guards.

## Boundary audit

- `spindle-core` has no dependency on adapters, MCP, SQLite, or runtime model
  code.
- The public tool and envelope DTOs for `set_active_project`,
  `init_grok_skills`, `get_writer_state`, and `get_scene_context` live in
  `spindle-core`, not `spindle-mcp`.
- Writer-state and scene-context envelopes, including Markdown rendering and
  standards insertion, are assembled behind `SqliteSpindleService`; MCP only
  invokes the service and serializes the result.
- MCP owns session defaulting, runtime `use_profile` switching, tool schema
  sanitization, lock scoping, HTTP `/mcp` + `/console`, and CLI operator
  subcommands (`configure-agents`, `test-agent`, `init-grok-skills`,
  `rebuild-search-index`, `backfill-scene-source-offsets`,
  `operator-delete-scene`, which are denied on model MCP transports via
  `OPERATOR_ONLY_TOOLS`). Input and output tool schemas are scrubbed of schemars'
  non-standard numeric `format` annotations (`uint`, `int32`, `float`, …) at
  the generation seam so strict JSON-Schema clients do not warn per field.
  Finalized schema lint, structural validation and transport discovery-byte
  guards are described in [Tool surface guards](tool-surface-guards.md).
  Generated profiles omit explicitly selected large output schemas
  (`REFERENCED_OUTPUTS`, 23 tools); full typed response schemas remain
  available through the v1 routes in
  [Tool response contracts](tool-response-contracts.md).

The service layer lives under:

- `crates/spindle-adapters/src/sqlite/service.rs`
- `crates/spindle-adapters/src/sqlite/project_resources.rs`
- `crates/spindle-adapters/src/sqlite/source_bridge.rs`
- `crates/spindle-adapters/src/format.rs`

`service.rs` retains the service type, shared state, and helpers. Cohesive
`impl SqliteSpindleService` blocks live under `sqlite/service/`: `branches.rs`,
`branch_snapshots.rs`, `canon_events.rs`, `canon_mining.rs`, `canon_policy.rs`,
`canon_ratification.rs`, `consistency.rs`, `consistency_jobs.rs`, `context.rs`,
`drafting/`, `editorial.rs`, `embedding_generations.rs`, `export.rs`,
`generation.rs`, `history.rs`, `imports.rs`, `import_hydration.rs`, `memory.rs`,
`packet_generation.rs`, `plan_amendments.rs`, `planning/`, `reader_sim.rs`,
`replan.rs`, `research.rs`, `reviews.rs`, `scene_changes.rs`, `scene_commit/`,
`scenes.rs`, `semantic_continuity.rs`, `semantic_judge.rs`, `validators.rs`, and
`voice_anchors.rs`. Family tests live in each family's `tests.rs`; `service/tests.rs`
holds shared fixtures. Supporting modules keep cohesive adapter concerns out of
that file: `project_resources.rs` owns `read_project_resource` pagination envelopes
and record-to-JSON resource projection helpers; `source_bridge.rs` owns external
source lookups; and `format.rs` owns pure presentation formatting shared by
service methods.

Architecture-sensitive boundaries are enforced by
`crates/spindle-core/tests/architecture_boundaries.rs`. The guard test checks
that:

- `spindle-core` does not import adapters, MCP, SQLite, or skill packaging.
- `spindle-skills` stays static asset packaging only.
- `spindle-harness` does not import SQLite service/repository internals.
- `spindle-mcp` does not define public `*Input`, `*Output`, or `*Envelope`
  DTO structs.

Run the focused guard with:

```bash
cargo test -p spindle-core --test architecture_boundaries
```

It is also covered by the normal workspace test command.

## Validators and background jobs

Continuity and craft validation run deterministically across write-tool outputs
(`temporal_findings`, `world_rule_hits`, `voice_drift`, `retcon_findings`,
`style_warnings`, and `anti_slop` on `SaveSceneDraftOutput`, `ReviseSceneOutput`,
`CommitSceneOutput`, etc.) and branch-wide scans (`check_consistency`,
`run_dual_persona_review`). Heavy model-backed calls (`check_consistency` with
`deep_check: true` and `run_dual_persona_review`) run as start-or-join
background jobs returning `status: "in_progress"` with a `job_id` so clients can
re-poll cleanly without hitting transport timeouts.

Validator cache rows live in `validator_finding`. Cache hits are
keyed by branch, scene, `validator_id`, `scene_text_hash`, and a validator
context hash derived from the relevant branch-scoped facts, rules, characters,
timeline events, temporal interventions, and style context. Service write paths
that alter canon, voice, style, or timeline state must resolve the matching
validator cache id, and read paths must use explicit branch-aware repository
queries. The continuity health resource
`bible://projects/{project_id}/continuity/health` exposes open findings,
resolved cache rows, branch lineage, orphaned temporal interventions, and
duplicate active canonical-fact keys for operational checks.

## Scene write path

The normal write path keeps generation, persistence, and validation separate
but connected:

1. The client prepares context with `prepare_scene` (including
   `drafting_packet_v1`, up to 8,000 chars of rating-gated
   `recent_chapter_prose`, and curated voice anchors from `save_voice_anchor`
   and `list_voice_anchors`) and writes atomically with `commit_scene`, which
   accepts inline `full_text` or a workspace-relative UTF-8 `prose_path`. It
   can also drive the step-by-step tools (`save_scene_draft`, `revise_scene`,
   `commit_scene_changes`).
2. Services persist branch-local scene updates (including auto-superseding
   older active `canonical_facts` where `scope = "evolving"`) through repository
   methods.
3. Services derive warnings, diffs, and consistency-related results.
4. Tool responses return scene IDs and typed DTOs from
   `crates/spindle-core/src/models.rs`.

`check_consistency` remains the broad audit surface for branch-scoped
consistency review.

Canon checks and writes for an inherited scene use the active descendant
branch, including child-only facts and overrides. Scene relationship deltas are
replaced on recommit; removing a pair from the continuity package reverses its
prior contribution. Branch-local relationship totals and their per-scene delta
ledger travel together through save-point snapshots and restores. Older snapshots
without a ledger restore with an empty ledger; their historical contributions
cannot be reconstructed. Canonical fact replacements retain their predecessor
links through save-point restore and merge; merging applies supersession only to
facts on the target branch. Voice profiles are keyed to their owning character,
so inherited characters' profiles are read-only until branch-local profile storage
is available.

## Drafting packet foundation

`spindle-core/src/drafting.rs` owns `DraftingPacketV1`, the scene card, source
provenance and assembly report contracts. `spindle-adapters/src/drafting.rs`
selects whole records and renders exact messages with a model-verified tokenizer
interface. It rejects unknown token budgets and mandatory overflow. An
internal, opt-in HTTP drafting path persists exact-byte artifacts and defines a
consumer-side accepted-text extractor trait. It requires a model-verified
tokenizer and is not exposed through authoring runs, which keep the default
generation path. See
[Drafting and revision design](drafting-and-revision-design.md) for the staged
integration and release gates.

## Editorial controller, host tasks, and budget ledger

`spindle_core::drafting::editorial` defines the opt-in editorial controller
contract: ordered stages, bounded hybrid host tasks, exact admission
reservations (per scene and per run), and prose-free attribution events linked
to `model_call` ids. `spindle-adapters` persists the controller as a locked,
atomically replaced JSON artifact and exposes hybrid submission/judging plus
agent-parity draft and bounded-revision service methods. A missing automated
judge keeps the incumbent and returns `pending_manual_judgment`; host token
usage that is unknown keeps the configured maximum charged. `spindle-harness`
persists resolved opt-in settings and reports controller status, remaining
caps, pending host tasks, and the next action/reservation in `status`/`resume`
dry runs. `EditorialPolicy::Legacy` is the default and leaves runs
byte-compatible; see
[Drafting and revision design](drafting-and-revision-design.md).

## Chapter pass, line edit, and book advisory

The opt-in editorial controller also carries an optional `line_edit` pass
(diction/syntax/dialogue polish on the cleared `line_edit` route, still gated by
deterministic checks and the swapped-order judge), a bounded chapter advisory
critique over deterministic scene windows with explicit coverage, and
author-selected chapter edits that reuse the scene acceptance gate with bounded
chapter context in both judge orders. Repetition memory builds only from
accepted prose (never rejected candidates), checkpoint reader/dual-persona notes
adapt into critic findings, and the book advisory queue reports summary gaps,
pacing drops, repeated devices, and unresolved promises without rewriting
anything. Both optional model passes default off; see
[Drafting and revision design](drafting-and-revision-design.md).

## The authoring-run editorial loop

The authoring supervisor (`spindle-harness`, driven through the `authoring_*`
MCP tools) runs a bounded per-scene editorial loop, one `authoring_execute_next`
call per step. The full spine is draft, verify, revise, commit, mine, annotate
beats, chapter summary, replan, and checkpoint. The state machine lives in
`spindle-harness/src/plan.rs` (`NextAction` / `determine_next_action`). Scene
phases are `pending → draft_saved → changes_committed → beats_annotated`; new
steps are added without changing those semantics, so older runs resume
unaffected. [Authoring supervisor](authoring-supervisor.md) documents the run
flow tool by tool; this section states its shape.

The loop's default posture is `hybrid`: for general, teen, and mature scenes
`authoring_execute_next` returns a host-draft instruction, and the active
assistant drafts in chat and saves through `authoring_save_scene_draft` with
its required continuity package. Passing `mode: "agent"` to
`authoring_execute_next` offloads drafting to the route. Explicit scenes always
draft through the `draft` route. Every automated pass has a host fallback, so a
project that configures no routes behaves as pure hybrid.

Besides `legacy_json`, `authoring_start_run` accepts
`draft_mode = "decoupled_prose"`, which splits pass 1, pure UTF-8 creative
drafting (`## DIRECTOR'S CARD`, the narrative packet, and genre craft signals
from `StyleIntent`) on `draft`, from pass 2, structured extraction across the
rating-cleared `["extract", "mine", "draft"]` ladder, plus decoupled raw UTF-8
revise loops. `[After Ch N]` checkpoint directives
deduplicate per checkpoint and strip bookkeeping lines, while auto checkpoints
guard against accepting partial in-progress dual-persona reviews.

Five run knobs beyond the draft, commit, annotate, and summary spine are opt-in
per run. Each defaults to off, so a run that opts into nothing is a plain
draft, commit, annotate, and summary run:

| Run knob (`authoring_start_run`) | Default | Enabled behavior |
| --- | --- | --- |
| `draft_mode` | `legacy_json` | `decoupled_prose` splits Pass-1 UTF-8 prose (`draft` + `## DIRECTOR'S CARD`) from Pass-2 structured extraction (`extract` \| `mine` \| `draft`). |
| `mining_policy` | `disabled` | `propose_all` inserts a `mine canon` step between commit and annotate; each committed scene is mined into staged canon deltas (§ staging below). |
| `max_revise_attempts` | `0` | `1` or `2` enables deterministic verification after each draft. A finding ≥ `warning` triggers bounded revision before commit. Explicit scenes always use a cleared `draft` route. For other ratings the host revises in hybrid mode and the draft agent revises in agent mode. |
| `checkpoint_policy` | `manual` | `auto_advisory` / `auto_strict` let the harness self-clear a checkpoint in-process on a severity threshold instead of blocking on `await_checkpoint_review`. |
| `replan_policy` | `disabled` | `propose_all` inserts a `replan future plans` step after each chapter summary; staged plan amendments chase the outline to realized reality (§ staging below). |

Verify is deterministic: it runs the scene-scoped subset
`spindle_core::models::SCENE_VERIFY_CHECKS`: retcon reachability, knowledge
timing, chronology, temporal coherence tier 1, quantity, currency, and
affordability, tone, content boundary, secret leak, canonical-fact
consistency, and the prose-drift, world-rule, voice, style, and anti-slop
validators. It makes no model calls; deep and model tiers stay
checkpoint-scoped for cost. The loop converges or stops: the same finding set
is never revised twice (an unchanged re-verify parks the scene), and parked
findings carry over to the checkpoint. Every pass
records an honest per-scene or per-chapter outcome in `authoring_status` (`mine_status`, `verify_status`,
`replan_status`, `auto_outcome`, …): a skip or error never reads as a clean pass,
and mining/verify/replan never block the run.

The auto checkpoint policies run the deep `check_consistency`, record the audit,
run sampled dual-persona reviews via the `review` route, and (under an auto
policy only) a cumulative reader simulation, then approve iff the deep-consistency
severity clears the policy threshold (`auto_advisory`: nothing ≥ `warning`;
`auto_strict`: zero findings). A blocked auto-checkpoint stays `pending_review`,
so the manual four-step escape hatch still clears it. Preconditions are
enforced at `authoring_prepare_run`: an auto policy requires the `review` route
to resolve rating-cleared for every rating in the run's range, and
`mining_policy` requires the `mine` or `review` route to clear every planned
rating. A rating neither covers fails at prepare, not mid-run. At run time,
mining falls back to `review` only when no `mine` route resolves: if a `mine`
agent is bound but not cleared for a scene's rating, that scene's mining skips
honestly even though `review` could have served it.

## The rating-clearance chokepoint (explicit-content offload)

Every model pass that carries scene prose is dispatched through one gate,
`resolve_cleared_route` in `crates/spindle-adapters/src/ai.rs`, which wraps route
resolution and additionally verifies the resolved agent's declared `ratings`
cover the scene's content rating (normalized compare) before any prose leaves the
process. No call site resolves a prose-bearing route directly. The prose-bearing
set is the `PROSE_BEARING_ROUTES` constant, seven routes:
`{draft, mine, extract, line_edit, reader_sim, review, continuity_semantic}`.
When a route cannot serve a rating, the pass skips honestly (a `pass_skipped`
journal event plus an honest status or finding), falls back to the host, or
degrades along the pass's ladder. It is never silently downgraded to an
uncleared model, and Spindle never rewrites explicit prose to make it routable.

The code refines the simple "gate by route name" in two ways.

The explicit gate is uniform across all prose-bearing routes, but the
system-prompt appendix is not. `draft` receives
`EXPLICIT_DRAFT_SYSTEM_APPENDIX`, which instructs on-page adult prose, while
every other prose-bearing route (miner, auditor, reviewer) receives
`EXPLICIT_ANALYSIS_SYSTEM_APPENDIX`. The invariant is uniform gating, not a
uniform prompt; instructing a miner to write adult prose would be wrong.

Two things are exempt. The manuscript-import routes (`IMPORT_ROUTES` =
`{import_extract, import_synthesize}`) are deliberately not in
`PROSE_BEARING_ROUTES`: content ratings don't exist until analysis runs, and
import is a direct operator action on the operator's own manuscript, so the
guard is an advisory nudge (`import_chair_clearance_advisories`), not a gate.
The replan differ carries no prose (summaries and metadata only), so no rating
clearance applies to it either. The model-backed deep tiers
`deep_temporal_coherence_issues` (intra-scene) and
`deep_world_rule_compliance_issues` (semantic) stamp each scene's rating on
their `review` dispatch and skip honestly on `RatingNotCovered`.

The normative specification is [§4 of the evolution design](spindle-evolution-design.md); a recording
fake-router contract test pins that no request carrying an explicit scene's prose
ever reaches an uncleared agent.

## Independent canon extraction (shadow contracts)

`spindle-core::canon` defines evidence-bound, versioned claims, explicit coverage
for ten predicate families, and source-preserving comparisons with legacy drafter
packages. `spindle-adapters::canon_extraction` supplies an independent `extract`
invocation and shared host acceptance gate. The invocation receives exact scene
bytes/hash, known entity display terms and preceding ratified evidence, with no
drafter package. Invalid quotes/UTF-8 offsets, hashes, resolved IDs, coverage and
payloads reject the report; missing/uncleared routes and incomplete work remain
explicit pending/failed outcomes. Unresolved labels remain unresolved proposals.

These are shadow Rust integration APIs with no default authoring cutover or new
MCP tool. Claims, agreement and confidence do not write canon. The initial engine
uses rating-cleared non-agentic HTTP routes, a 2,000-output-token cap, 60-second
foreground timeout and conservative input-byte guard. Token/cost/latency rollout
gates remain unmeasured. Provider model, configured agent identity and existing
model-call attribution remain distinct. The accepted-text consumer interface
belongs to the drafting path; `IndependentCanonExtractor` implements it without replacing its
exact-text/receipt/retry binding. Its local task cache and optional typed
`canon_audit` survive successful restart, reject changed-input task reuse, and
revalidate evidence on load. Compatibility write arrays stay empty. Host reports
can complete pending tasks through the same gate without replacing completed
reports. Existing callers without an audit retain their legacy serialization.
See [ADR 0005](adr/0005-independent-canon-extraction.md) and
[Canon memory design](canon-memory-design.md) for the remaining event-store and
ratification stages.

`spindle_harness::artifacts::LegacyPackageExtractor` implements the same port for
an existing drafter-supplied `GeneratedScenePackage`. It is bound to one frozen
request, exact accepted bytes/hash and receipt; retries with changed identity fail.
Its projection round-trips through the existing package converter without adding
claims or an independent audit. It makes no model call and applies no canon.
The legacy authoring default remains unchanged; independent extraction is opt-in.

`spindle_core::canon` (re-exporting internal `events` and `reducer` modules) defines the
append-only canon event schema (`CanonClaimRecordV1`, `CanonDecisionV1`,
`CanonEventV1`, `CanonSourceMapEntryV1`, `CanonSavepointCheckpointV1`) and pure
deterministic reducers (`state_at`, batch precondition/conservation validation,
parent-chain coverage/whole-record/delta-event masking, source invalidation,
checkpoint rollback, and 3-way branch merge). The canon event tables and
`sqlite::repository::canon_events` / `sqlite::service::canon_events` persist the
append-only store and rebuildable projections (`canon_projection_state`,
`canon_projection_checkpoint`) without cutting over legacy state tables yet.

## Canon policy and per-project cutover

`spindle_core::canon::CanonDecisionV1` / policy evaluation (exported from `spindle_core::canon`) is the pure, versioned v1 ratification policy. It
verifies every claim's UTF-8 evidence spans against the exact accepted revision
hash/bytes, rejects ambiguous entities and error-level contradictions against
ratified canon, and only auto-ratifies direct present narration with package and
independent-extractor agreement plus held-out calibration (minimum sample, ≥99%
point precision and a reported Wilson lower bound). Deaths/resurrections, secret
disclosures, promise payoffs/abandonments, invariant retcons, new world laws,
temporal interventions and ambiguous claims never auto-ratify in v1; they stage
as provisional for an author decision. Explicit operator declarations may
ratify ordinary claims without package agreement but remain subject to the same
safety route. Each evaluation records an audited `CanonDecisionV1` with policy
version, confidence inputs, precondition summary and idempotency key.

`sqlite::repository::canon_policy` persists policy decisions, events and claim
status atomically; a supplied `previous_decision_id` is compare-and-appended and
a stale tip fails without writing. Revocation appends `Withdraw` events for the
bad batch and its dependents, invalidates affected claim rows, and returns the
scene/chapter summary keys that later memory layers must recompute. Original
events and audit decisions are never deleted. Pending provisional work is
reported explicitly, and a checkpoint cannot claim continuity-clean while
eligible claims lack a final decision.

Per-project cutover lives in `canon_cutover_state`. `legacy` is authoritative
by default; forward transitions to `dual_write`, `shadow_read` and `canon_read`
require the compatibility parity/quarantine readiness gate, while rollback is
always allowed. In cutover modes the existing authoritative write paths
(`commit_scene_changes`, `commit_character_state`, `register_canonical_fact`,
`record_knowledge`, `update_relationship*`, `update_promise_status`) append
audited canon decisions in the same transaction and mark their exact legacy
snapshots in `canon_source_map`, so a backfill rerun is idempotent. Reads route
through canon projections in `canon_read`, compare but retain legacy reads in
`shadow_read`, and default to legacy. Legacy-unverified rows participate in
compatibility reads and lexical prefilters but remain warning/info-only until an
evidence-verified claim or operator ratification corroborates them.

## Shared claim-vs-canon validation

`spindle_core::canon` (`claim_validation` re-exports) provides the shared validator contract for
claims checked against ratified facts, knowledge edges, world rules and secret
circles. The lexical prefilter remains the first inexpensive retrieval hint and
is never treated as contradiction proof. Deterministic lanes then compare
normalized claims: unkeyed attribute prose drift (subject + attribute head +
explicit value antonym, with negation/irrealis/dialogue controls), paraphrased
knowledge references before the recorded learned position (distinctive-token
overlap + communication/recording verb + negation/time controls), and secret
values in narration attributed to the nearest named out-of-circle actor. A
`SemanticClaimAdjudicator` port covers prose rules that cannot be reduced to a
typed predicate; when no route is configured or the route fails, the report
carries an explicit `Degraded`/`Incomplete` status instead of reporting a clean
scan. Findings carry check type, severity, evidence span/quote, entity ids, lane
and a stable dedup key.

`spindle_core::character_mentions` is the shared cast mention resolver: it
builds full-name, forename, surname and explicit cast-alias candidates, and
disables any candidate that could refer to more than one character. Knowledge
timing, secret presence/attribution and dead-character detection all use it, so
first-name prose is visible without guessing across a shared forename. Pronouns
are only used conservatively (a nearest named antecedent, or a known
current-scene cast state); the resolver never treats a bare pronoun as a
character mention. First-person narration (`I`/`me`/`my`/`mine`) resolves only
when a chapter plan names the scene POV or the cast has exactly one protagonist;
`mentions_with_pov` is the shared API for knowledge/attribute/quantity-style
consumers and never guesses a POV.

Knowledge paraphrase matching accepts two strong stemmed content tokens
(`forged`/`forgery`/`forging` normalize together) while requiring at least one
substantive token, so thin two-word overlaps do not become findings. The
dead-action verb check recognizes irregular past and third-person finite forms
(`met`, `ran`, `counts`, `sees`) in addition to regular `-ed`/`-ing` forms, with
the same candidate-local memory/letter/dream/flashback framing.

Dead-character detection reads both `character_states.status` and canonical
`life_status` facts. A canonical death strictly before the scene plus a
current-scene cast state or named/alive action is a contradiction; memories,
letters, dreams, flashbacks, recordings, corpses and graves are framed out. The
existing `retcon_reachability` issue is retained and a stable
`dead_character_acting` alias is emitted for consumers that expect the
detector's first-class name. Attribute prose drift covers eye/hair/skin
colour, handedness, height (numeric feet/inches and centimetres within a
one-inch tolerance), scars, build and sight/vision with plural/inflected heads,
family-specific antonyms, first-person subjects for every family and
conservative negated forms ("not tall", "no scar"), while keeping the subject +
head + antonym precision gate.

Dead-character detection treats a newer living `character_state` as a
respawn/resurrection that supersedes an earlier death. The newest state is
selected at the scene's position, so a scene's own state clears the flag from
that scene onward, and a state declared by the same `commit_scene` /
`commit_scene_changes` call is applied to the write-time scan before it is
persisted. A per-character canonical `mortality` setting (for example
`respawns`) or a world rule that declares a return-from-death mechanism exempts
that character; negated declarations such as "no resurrection" do not. A death
followed by action with no respawn recorded, and a same-commit state that keeps
the dead marker, still report.

The deterministic lanes are wired into `check_consistency`'s
`canonical_fact_prose_drift`, `knowledge_timing` and `secret_leak` checks and
into the shared retcon scanner used by verify/commit. World-rule scanning
semantics v4 recognizes common inflections of plain verb patterns and promotes
an explicit cost-omission ("invoked ... with zero battery charge", "unbloodied
palms") to a likely violation. The original lexical-only findings and their
check types remain; no model-required lane is reported as zero findings.

## Layered derived memory and retrieval

`spindle_core::memory` defines the four derived memory layers (scene → chapter →
arc → book), coverage ranges, freshness/staleness, secret/reader visibility,
dependency edges, durable recompute jobs, budgeted context metadata, ordered
thread retrieval and direct-state entity retrieval. Summaries are derived
memory only; they never establish canon. Cursor filtering happens before layer
selection: a chapter/book/arc summary spanning the cursor is omitted and its
eligible children are used instead. Hidden secret facts and non-reader-visible
summaries are filtered before selection.

Three tables hold it: `memory_summary`, `memory_summary_dependency`, and
`memory_recompute_job`. `rebuild_layered_memory` deterministically derives scene
summaries from final prose + revision hashes, rolls chapters up from
`chapter_summary` (or child scenes), groups chapters under an explicit
`arc:unassigned:<book>` group until arcs are modeled, and rolls books up from
`book_digest`/chapters. Saving a scene marks its scene summary and every
transitive ancestor stale through the dependency DAG and queues deduplicated
lazy recompute jobs; stale rows stay visible as stale until a rebuild clears
them. `story_so_far` prefers fresh layered chapter summaries before the cursor
and falls back to the legacy recency path when memory has not been built.

`retrieve_open_threads_layered` reserves capacity per thread class, orders
overdue → due soon → blocking contradiction → scene/cast relevance → age →
stable id, labels planned deadlines separately, and reports overflow and the
next page offset. `retrieve_entity_state_layered` assembles state from the
existing stable-id snapshot (location/possessions/injuries/knowledge/neighbors)
with an explicit `direct_state` provider, so entity state is available without
an embedding provider.

## Staging and ratification (canon deltas and plan amendments)

While a drafter's structured continuity package (`character_states`,
`canonical_facts`, `relationship_updates`) is committed directly during
`commit_scene_changes`, post-commit mined canon deltas and post-chapter plan
amendments never reach the bible directly. They land in a staging table and
are applied only through an explicit operator decision. Two staging classes
share one lifecycle:

- Canon deltas (`canon_delta`, [ADR 0001](adr/0001-canon-delta-classes.md)).
  Each committed scene can be mined (`mine_scene_canon`, or the run's
  `mine canon` step) into proposed, per-class, evidence-quoted deltas across
  fourteen classes. Each class maps to exactly one existing write tool on
  apply, so mining opens no new write path. The operator lists the ratify queue (`list_canon_deltas`) and decides a
  batch (`decide_canon_deltas`: apply/reject, optional edit-before-apply, all-or-
  nothing pre-flight, apply dispatched per class to `register_canonical_fact` /
  `update_promise_status` / `update_relationship` / `commit_character_state` /
  `record_knowledge` / `annotate_scene_beats` / `commit_quantity_state` /
  `update_entity` / the `create_*` tools). Re-mining supersedes a scene's prior
  `staged` rows; decided rows are history.
- Plan amendments (`plan_amendment`,
  [ADR 0003](adr/0003-plan-amendment-classes.md)). After each
  chapter summary the replan differ compares realized reality against the
  not-yet-drafted chapters' plans and stages amendment proposals across eight
  classes, applied through the existing plan write paths
  (`plan_chapter` / `create_narrative_promise`). The lifecycle mirrors
  `canon_delta` exactly (`list_plan_amendments` / `decide_plan_amendments`). An
  immutability guard rejects any amendment whose target chapter already has a
  drafted scene at apply time (the outline chases the story, never the reverse),
  and applying snapshots the prior plan into `prior_state` and bumps
  `chapter_plan.plan_revision` so the outline keeps recoverable history.

Both staging classes only propose; nothing auto-applies. Authoring runs accept
only `mining_policy = "disabled" | "propose_all"` (any `auto_accept` value is
rejected at input validation), and plan amendments have no auto-accept policy
either. Both class vocabularies are one-way doors fixed by their ADRs (0001,
0003): renames or reshapes would strand staged rows and break decided-audit
replay. The `canon-steward` skill teaches both
ratification workflows.

## Circle-of-trust secrets

A canonical fact can be declared secret (`register_canonical_fact { secrecy:
{ holder_ids, concealment_note? } }`): `canonical_fact.secret` plus one
`knowledge_fact` row per holder linked back through
`knowledge_fact.secret_of_fact_id`. From then on the circle of trust is derived,
never duplicated: `circle(fact)` is the set of characters with a linked
knowledge row, and it is cursor-aware through each row's `learned_at`. The full
design and non-goals are in
[Secret knowledge gating design](secret-knowledge-gating-design.md).

Three enforcement surfaces:

- Context gate. A single `SecretVisibility` resolver (`format.rs`, called by
  the assemblers in `sqlite/service/context.rs`) enforces one rule per scene: if no circle member
  is present the fact is withheld from every context carrier (hard
  constraints, subject snapshots, knowledge briefing, semantic recall, digest
  open-threads); if a circle member is present it renders in a non-truncatable
  `[SECRETS IN PLAY]` hard-constraint block naming who knows, who is present and
  unaware, and (POV-only variant) that narration may carry private awareness while
  dialogue and others' behavior must not. A reveal is `record_knowledge` (or a
  `knowledge_learned` save-package entry / mined delta) with `secret_of_fact_id`
  set; it expands the circle from that placement forward and never leaks backward.
- The `secret_leak` audit, the audience-direction complement to
  `knowledge_timing`. A deterministic tier runs for exact or paraphrased secret
  content in attributed dialogue/narration, reported speech, written
  notices/broadsheets/letters read aloud, and role/collective disclosers
  (`a dockworker`, `the clerk`, `everyone`). Holder/in-circle actors and
  dream/memory/flashback/rumor frames stay silent. A model-backed behavioral
  tier (`deep_secret_behavioral_leak_issues`) runs under `deep_check`,
  rating-gated through the chokepoint with honest-skip.
- The reader-visibility rule for reader artifacts (below), which is
  deliberately stricter than the character-facing context gate.

## Searching the active branch

`search_bible` applies `subject_table` before ranking and returns at most
`limit` results (default 20, maximum 100). A blank query or a zero limit
returns no matches. Unsupported table and field combinations return an error.

| Mode | Field | What is searched |
|---|---|---|
| `semantic` (default) | Omit | Whole indexed documents for scene, character, location, world_rule, faction, religion, economy, plot_line, term, conflict, theme, motif and narrative_promise. Coverage depends on documents present in the active generation. |
| `exact` | Omit | FTS5 expression over scene, character, location and world_rule. |
| `exact` | `name` | A phrase in character names and aliases, location names or world rule names. A scene has no name. |
| `exact` | `content` | A phrase in scene prose or summary, character details, location details, or world rule description and notes. |
| `exact` | `tags` | A complete label on world_rule, faction or religion. ASCII case is ignored. Repeated tags produce one result per record. |

Text indexes use the existing FTS5 tokenizer and stemming. The deprecated
`fuzzy` mode is an alias for `exact` and supplies no spelling correction.
Request `format` of `markdown` to add a formatted copy of the same matches.
`budget_tokens` keeps the highest-ranked prefix of whole matches that fits
the serialized response, including the Markdown copy, at four characters per
estimated token. A budget below the size of the response fields still returns
those fields with empty values.

## Search embedding index generations

Search embeddings are stored in provider- and dimension-aware generations
rather than one fixed `FLOAT[64]` vec0 table. A generation identity includes provider,
model, dimension, metric, normalization and version; each generation owns a
validated dynamic vec0 table (`vec_embedding_gen_<hash>`), while
`search_embedding` stores `generation_id`, `dimension` and a variable-length
`dimension * 4` BLOB. Existing token-hash-v1 rows are preserved as generation
`token-hash-v1:64`; no vector is padded, truncated or reinterpreted.

Every stored or queried vector is checked for emptiness, exact dimension,
non-finite values and f32 overflow before it reaches vec0. Queries load the
project's active generation and only search that generation's table, so a query
from a different provider/model/dimension is rejected rather than compared;
`search_bible`, semantic scene recall and fallback entity resolution all use
`embed_query_for_active_generation`.

Rebuilds are resumable and non-destructive: the target generation and its table
are created first, already-written rows are skipped on restart, and the active
generation keeps serving until completeness and an optional rank-based retrieval
quality probe pass. Generation build/active/retired/failed lifecycle is tracked per project in
`embedding_generation_project`, so the same shared spec/table can be migrated by
different projects independently. Activation atomically updates the project's
`embedding_index_state` and retires the previous generation with a rollback
window; rollback replays the previous pointer while its window is open. Active
document writes and source deletes/clears bump a per-project `write_epoch` in
the same transaction; activation requires the epoch to be unchanged and a
rebuild retries catch-up when it moves, so an edit, delete or new entity cannot
be lost between the source snapshot and the pointer switch. Source rows and the
epoch are read in one snapshot transaction. A provider
failure or failed quality gate marks the target failed and leaves the serving
index untouched. Per-project active state lets different projects migrate
independently. The legacy token-hash fallback remains available when no HTTP
embedding route is configured; an explicitly configured HTTP generation that
fails degrades to honest unavailable status rather than fabricating a vector.

## Run journal, SSE, and operator console

Each authoring run appends to an append-only event journal
(`authoring_run_event`, [ADR 0002](adr/0002-authoring-run-event-journal.md)):
one row per observable transition, written after the state change commits (a journal-write error logs at `warn` and never fails the run
step). Payloads carry IDs, artifact paths, counts, and enums only, never prose,
fact text, evidence, or model output, so the stream is safe to leave open on a
shared screen. The kind vocabulary and payload shapes are a one-way door fixed
by ADR 0002; consumers must ignore unknown kinds/keys. `authoring_status` (the run
tables) remains the source of truth; the journal is the timeline view. Host
`scene_drafted` rows may include an additive `anti_slop` summary (ids +
counts). The console timeline renders it when present. Chapter-scoped
shelf quotas roll across earlier scenes in the same chapter. Learned
false-positive suppressions, captured from kept style edits, apply on later
scans. Experimental structural observations stay off unless
`[anti_slop] experimental_structural` is set.

The journal streams over the existing HTTP surface at
`GET /events?topic=run:<authoring_run_id>` (SSE `id` = `seq`, `event` = kind,
`data` = payload JSON), replayed from `Last-Event-ID`+1 then followed live;
`/events` with no topic is the model-routes snapshot.

The operator console is served at `/console` when HTTP mode is on
(`SPINDLE_HTTP_ADDR`): a single embedded HTML page with no build step or external
assets. It reads run status, the compiled manuscript, and staged canon/plan
queues through localhost-only `GET /console/api/*` service reads, and follows a
run's journal live over the SSE topic above. Series, reader memory, editorial
decisions, and local release actions use an MCP session at `/mcp`; ratification
still goes through the guarded `decide_*` tools. The GET endpoints never mutate.
Cross-site browser requests are rejected. When an Origin header is present, it
must match the loopback authority; native MCP clients without one remain supported.

## Craft evaluation layer

Two deep, checkpoint-scoped craft passes ride the same deep-check / honest-skip
pattern as `promise_payoff_detection`:

- `scene_purpose_fulfillment` (a `check_consistency` deep tier) asks whether a
  drafted scene accomplishes its chapter-plan `purpose` field; a `fulfilled:false`
  verdict is one advisory `info` finding (purpose drift is often the story
  improving, not breaking), rating-gated per scene with honest-skip.
- Cumulative reader simulation runs under an auto checkpoint policy: a persona
  derived from the reader contract reads the checkpoint range's chapters in order
  with rolling memory (`reader-sim-notes.json` per run) and reports per-chapter
  engagement. It enriches the checkpoint but is not a gate: concerns never fold
  into the approve or block verdict. It is fully rating-gated via the `reader_sim` route
  (falling back to `review`) with honest-skip.

Style learning from operator edits, opt-in per project through
`project.style_learning`, captures the before/after pair when an operator re-saves
an agent-drafted scene with changed prose as a *style-edit candidate* feeding the
existing `refresh_style_profile` dry-run and live review flow. It adds no
tools, nothing enters a profile without an explicit refresh, and
explicit-rated candidates are withheld unless the `style_analyze` route is
explicit-cleared. Provenance across the domain is modeled by the
`spindle_core::provenance::Provenance` vocabulary (scene / chapter / book / file /
asserted-by-author / imported / derived), which records where a value came from.

## Canonical fact lifecycle (`invariant`, `evolving`, `conditional`)

Canonical facts declare `scope: "invariant" | "evolving" | "conditional"`.
Mutable (`evolving`) state automatically supersedes prior active values for
the same key on `commit_scene` / `commit_scene_changes`, and active evolving keys
from `get_chapter_briefing` guide autonomous Pass-2 extraction. See the cutover
and claim-validation sections above for the append-only canon event store.

- Any schema/tool change that affects facts must update docs and tests in the
  same change.

## Reader-facing artifacts (spoiler-bounded)

`export_recap` and `export_series_bible` (evolution design §3.8) are pure
read models over existing branch data, with no model calls. Both assemble reader-facing Markdown
bounded at a story-index cursor (end of `through_chapter` / `through`, whole
book/project when absent) and both take an opt-in `write_to_workspace` that
reuses the same workspace `artifacts/` write as `compile_manuscript`
(canonicalize + `starts_with` confinement).

A single resolver (`reader_withheld_secret_values` in
`crates/spindle-adapters/src/sqlite/service/export.rs`) enforces the reader-secret rule
for both tools, and is deliberately stricter than the scene-context circle gate:
a `secret` canonical fact is only surfaced once a linked `knowledge_fact` reveal
row is `reader_visible` with a dated `learned_at` at or before the cursor. The
standing circle-of-trust holder row a secret declaration writes (learned_at
NULL) is dramatic irony, not a reader reveal, so it does not lift the veil.
Operator-facing lookup/recap flows live in the `bible-librarian` skill.

## Quantity and economy continuity

Money, named prices, and progression systems (LitRPG/cultivation) are tracked as
typed canon, not free-text lore. Economies and their *price facts* (numeric
canonical facts with a unit) surface in scene context. A per-project quantity
scheme (`project_quantity_scheme`) plus append-only, position-stamped quantity
state (`quantity_state`) track wealth and progression as ordered bands
(band-primary; amount optional). Enforcement rides the existing rails: the
`quantity_drift`, `currency_consistency`, and `affordability` arms of
`check_consistency`, a `[WEALTH/STATE]` scene-context hard constraint, a WarnOnly
band-jump advisory on `commit_quantity_state`, and branch-merge carrying. The
full design and roadmap are in
[Continuity quantity design](continuity-quantity-design.md).

## Temporal coherence (in-scene)

In-world timing is guarded on two axes. The between-scene axis is the
`chronology` arm of `check_consistency` (a later scene rewinding the story
clock). The within-scene axis is the `temporal_coherence` arm: a pure,
deterministic prose scan (`spindle_core::temporal::scan_temporal_coherence`,
infrastructure-free domain logic) that reads one scene's drafted prose and flags
an unsignaled time-of-day jump (teleporting time), prose that contradicts its
own established time of day (drifting time), or a scene whose clock declares a
multi-day `duration_days` but whose prose renders the span as one unbroken block
(an unrendered declared span). It is prose-only and runs without a calendar; its
time lexicon covers parts of day, meal names, canonical hours, and meridian clock
times. High-precision/low-recall (conservative band-jump thresholds, word-boundary
matching, greeting/recollection guards, suppression on `temporal_mode` and coarse
`precision`), so findings are advisory `warning`s.

The same deterministic scan (via the shared `scan_temporal_findings` adapter
helper, mapping each hit to a `ConsistencyIssue`) surfaces at three
enforcement points, all advisory: the immediate `temporal_findings` field on
`save_scene_draft` / `revise_scene`; a `temporal_findings` field on
`commit_scene_changes` that is held separate from `blocking_continuity_findings`
and emitted at `warning` severity, so it can never block a commit under any
`continuity_gate` (including `BlockErrors`); and the branch-wide
`check_consistency` arm.

That deterministic scan is tier 1. `check_consistency` with
`deep_check: true` adds tier 2, `deep_temporal_coherence_issues`, a
model-router-driven semantic pass (one `review`-route call per scene) that recovers the idiomatic /
implied time jumps the fixed lexicon cannot, mirroring the existing
`deep_world_rule_compliance_issues`. It parses structured findings (tolerant of
code fences) and degrades to no extra findings when no review model is
configured, so Tier 1 always stands alone. Both tiers emit the same
`temporal_coherence` check_type at `warning` severity. The prevention half is the `[IN-WORLD TIME]` hard
constraint built by `SqliteSpindleService::temporal_anchor_constraint` and
surfaced in both `get_scene_context` and `get_chapter_briefing`: it feeds the
previous scene's end clock and location forward as the expected start, so the
drafting model anchors where and when a scene takes place: the temporal twin
of the spatial "White Room" grounding rule. A scene's location is persisted in
`scene.location_id` from the `location_id` on `SaveSceneDraftInput`. The scope
note on deferred natural-language parsing that motivated this layer is in
[Continuity timing design](continuity-timing-design.md).

## Voice drift and retcon checks

Voice drift (`voice_drift`) and retcon reachability (`retcon_reachability`) are
validators in `crates/spindle-adapters/src/sqlite/validators.rs`, cached per
`scene_text_hash` and context hash like the other prose validators, and
run by default in `check_consistency`. `voice_drift` is also in the scene-scoped
`SCENE_VERIFY_CHECKS` subset the in-run verify step uses. Retcon checks also run
the shared character-state scanner on save/revise, commit, scene verify and broad
consistency scans, resolving inherited scenes against the active branch. A named
action after a prior-scene deceased state yields one scene-attributed
`retcon_reachability` issue; mentions and explicitly marked memories, flashbacks,
recordings, dreams and hypothetical actions are excluded by a conservative lexical
prefilter scoped to the named action (including ordinary conditional clauses).
An object such as a recording-room door does not suppress an action. It is not
a semantic claim extractor. Same-scene final death states
are excluded because within-scene ordering is not yet available. Free-text death
statuses remain warnings; `status:deceased` remains an error. This state scan is
uncached so state changes cannot leave a stale text-only hit. The `continuity-editor`
skill documents both alongside the rest of the check catalog.

## Initial planning engine

Core `planning` contracts define closed operations with typed existing/proposal
references, `PlanningArtifactV1` envelopes, structured schedules (`promise_events`,
`pov_plan`, `intensity_targets`), RFC 6901 JSON-pointer validation findings, and
session/call budget receipts. The planning tables hold pre-project sessions,
proposals, and the operation ledger; apply attempt history, operation audit and
output fields, and a deferred search-index queue; and
`planning_generation_attempt`, for durable route-generation attempts with
`retry_key` idempotency. The engine exposes the `planning_begin`,
`planning_advance`, `planning_status`, and `planning_decide` MCP entry tools,
alongside the `new-book` skill and profile and `evals/plan_judge.py`. Staged proposals can be rebased (`action=rebase`)
against presentation-only edits, and chapter manifests satisfy the scene level cleanly.
`sqlite/service/planning/apply.rs` translates the allowlist through existing
service methods, and `sqlite/service/planning/generate.rs` drives bounded
generation across `plan` (`contract`, `cast_world`, `series_arc`) and `outline`
(`book`, `chapter`, `scene`) routes using versioned prompt IDs
(`planning_contract_v1`, `planning_seed_v1`, `planning_series_arc_v1`,
`outline_book_v1`, `outline_chapters_v1`, `outline_manifest_v1`,
`planning_repair_v1`). Built-in local stubs and `adapter_kind == "local"` are
rejected for creative planning; a real `review` agent is used only on explicit
`allow_review_backend` opt-in. Call, token and optional external USD ceilings are
checked before dispatch, with at most one repair attempt on validation failure.
Missing routes, stubs, rejected outputs and exhausted budgets return honest
outcomes (`needs_route`, `model_output_rejected`, `budget_exhausted`) with a
`PlanningHostRequest` fallback; host and labeled `fixture` submissions run
through the same staging validator and all output lands only as staged proposals.

Human acceptance preflights the complete selected dependency closure in a
rollback-only application transaction, then commits one domain operation and
its durable receipt at a time. Initial project/branch attachment shares its
creation receipt's commit; root aliases preserve the initial book/chapter IDs.
Interrupted retries reuse immutable receipts. Failed batches report their
committed prefix, failed operation and not-reached suffix. Rejection and
supersession cannot hide partially applied history. Snapshots protect reader
contract, refs, target hashes and revisions. Verified approved writes advance
later snapshots only when they match the transaction-local pre-write state;
unrelated external edits remain stale. Acceptance rechecks active branch,
visible IDs and persisted-prose guards. An active authoring run freezes roots
and requires amendments for existing plans (including inherited or cached run plans), while missing future chapters may
still be filled. Project-wide contract/allocation guards also respect runs on
other branches. Active-run projection refresh remains a later integration step.

`sqlite/pool/application.rs` pins reads to the writer inside this bounded async
unit of work. Planning-used repository transactions nest through savepoints.
Other writes wait on the application gate; cancellation rolls back before that
gate is released. Semantic embedding work runs after commit, from a durable
queue, and pending refresh counts remain visible if indexing fails. See
[ADR 0004](adr/0004-initial-planning-ratification.md) and
[Planning engine design](planning-engine-design.md); existing
canon-delta and plan-amendment classes and human ratification policies remain
unchanged.

## Migration ledger

Refinery builds the SQLite schema by applying the 81 SQL files in
`crates/spindle-adapters/migrations/` in version order from `V0001` through
`V0083` with `abort_missing` semantics.
`V0035` and `V0046` are intentional gaps documented in the
[migrations README](../crates/spindle-adapters/migrations/README.md).

| Migration | Adds |
| --- | --- |
| V0001 to V0019 | Core story bible, authoring runs (`V0007`), style profiles (`V0011` to `V0016`), story time (`V0017`), book digest (`V0018`), scene intensity (`V0019`) |
| V0020 | `project_quantity_scheme` + append-only `quantity_state` (money/progression bands) |
| V0021 | `scene.location_id` (spatial + temporal grounding) |
| V0022 | narrative-convergence audit fields (plot-line connected ids, conflict `escalation_demonstrated`, pacing-curve `intensity_points`) |
| V0023 | circle-of-trust secrets (`canonical_fact.secret` / `concealment_note`, `knowledge_fact.secret_of_fact_id`) |
| V0024 | `canon_delta` staging queue (ADR 0001) |
| V0025 | authoring-run `mining_policy` + per-scene `mine_status`/`mine_detail` |
| V0026 | authoring-run `max_revise_attempts` + per-scene `verify_status`/`revise_attempts` |
| V0027 | `authoring_run_event` append-only journal (ADR 0002) |
| V0028 | authoring-run `checkpoint_policy` + per-checkpoint auto outcome |
| V0029 | `plan_amendment` staging queue + `chapter_plan.plan_revision` (ADR 0003) |
| V0030 | authoring-run `replan_policy` + per-chapter `replan_status`/`replan_detail` |
| V0031 | style-learning-from-edits (`project.style_learning` + edit candidates) |
| V0032 to V0040 | Generation receipts, research archiving, receipt-to-scene binding, minimum scene word count, character aliases, scene-optional canon facts, deep-check cache, and promise status history (skips `V0035`) |
| V0041 | `model_call` telemetry ledger (`get_model_usage`) |
| V0042 to V0045 | Serial-episode releases, reader memory, editorial queue, and `anti_slop_suppression` (`V0045`) |
| V0047 | `model_call` attribution columns (`scene_id`, `run_id`, `route`, `prompt_template_id`, `prompt_version`, `context_packet_hash`, `temperature`, `top_p`, `max_tokens`) |
| V0048 | branch-scoped canon uniqueness, per-scene relationship delta ledger, and fact replacement links (renumbered from unshipped `V0046` so `V0047` databases upgrade in order) |
| V0049 | initial-planning sessions/proposals and operation receipt foundation (ADR 0004) |
| V0050 | planning apply attempts, operation audit/output fields and deferred semantic-index refresh queue |
| V0051 | append-only canon event store (`canon_claim`, `canon_decision`, `canon_event`, `canon_source_map`, rebuildable `canon_projection_state`, `canon_projection_checkpoint`) |
| V0052 | planning route-generation attempt ledger (`planning_generation_attempt`) with prompt/schema hashes, usage receipts, JSON-pointer findings and host-fallback envelopes |
| V0053 | Durable `scene_commit_receipt` for idempotent `commit_scene` writes |
| V0054 | `canon_cutover_state` per-project cutover tracking (`legacy` \| `dual_write` \| `shadow_read` \| `canon_read`) |
| V0055 | `memory_summary`, `memory_summary_dependency`, and `memory_recompute_job` layered derived memory |
| V0056 | provider/dimension-aware embedding index generations: variable-length `search_embedding`, generation registry, per-project active/previous state, legacy 64-dimension preservation |
| V0057 | optional calendar leap-year rule (`calendar_leap_rule`) |
| V0058 | `semantic_continuity_cache` validated judge report cache for experimental semantic continuity lane |
| V0059 | `voice_anchor` branch-scoped voice anchor bank (`save_voice_anchor`, `list_voice_anchors`) |
| V0060 | `authoring_run.draft_mode` supporting `legacy_json` and `decoupled_prose` |
| V0061 | Import extraction completion per session, pass, and source slice, including empty results, with a view of current scene entity extractions |
| V0062 | Planning settings revision separate from usage and outcome updates |
| V0063 | Authoring scene revision stamps and continuity receipts for recovery without replaying side effects |
| V0064 | Per-dispatch planning usage reservations and delivery status, with legacy spend allowances and interrupted attempts carried forward |
| V0065 | Source kind and authored branch on search embeddings and refresh entries, plus storage for retired legacy embeddings |
| V0066 | Scene source fingerprints for newly mined canon proposals |
| V0067 | Explicit voice anchor origin IDs unique within a project and branch |
| V0068 | Atomic draft revision save receipts keyed by project, branch, and operation |
| V0069 | Explicit acceptance flag for structural placement in import reviews |
| V0070 | Import hydration intent and report per session and target branch, preserving previously published reports |
| V0071 | Entity table added to semantic refresh queue keys |
| V0072 | Import hydration operation keys bound to request digests and destinations, surviving destination deletion |
| V0073 | Checkpoint operation receipts with save-point IDs reserved before publication |
| V0074 | Monotonic scene replacement revisions, run-scene references to replaced revisions, and scene commit handoffs |
| V0075 | Generation receipt lineage and dispatch holds, with legacy model-call associations retained where supported by receipt evidence |
| V0076 | Authored or derived origin on chapter outlines |
| V0077 | Drafting sources on character states, voice profiles, and voice anchors, plus authored-field tracking for character states |
| V0078 | Scene beat intensity provenance and its original rewrite invalidation trigger |
| V0079 | Source content rating for chapter outline guidance |
| V0080 | Reviewed prose digest on chapter summaries for adoption during an authoring run |
| V0081 | Empty chapter summary markers that suppress inherited summaries |
| V0082 | Physical scene prose revision stamps and triggers, superseding the original intensity invalidation trigger |
| V0083 | Detached promise history preserves descendant edits on owner-branch rewind, with persistent promise journal ordering |

## Where to make changes

Use this map when you need to patch behavior quickly.

- Add or modify tool DTOs: `crates/spindle-core/src/models.rs`.
- Add or modify continuity and validator-facing DTOs:
  `crates/spindle-core/src/models.rs`.
- Add or modify MCP session/defaulting/schema behavior:
  `crates/spindle-mcp/src/tools/session.rs`, `serialization.rs`, or `schema.rs`.
- Change repository persistence/query behavior:
  `crates/spindle-adapters/src/sqlite/repository/` by aggregate (`projects.rs`,
  `scenes.rs`, `characters.rs`, `canon.rs`, `relationships.rs`, `branches.rs`,
  `plans.rs`, `authoring.rs`, `style.rs`, `imports.rs`, or `search.rs`). Shared
  parameter types, transaction primitives, and snapshot helpers remain in
  `crates/spindle-adapters/src/sqlite/repository.rs`; aggregate tests live in
  each family's `tests.rs`, with shared fixtures in `repository/tests.rs`.
- Change business logic or tool orchestration:
  `crates/spindle-adapters/src/sqlite/service/` (choose the corresponding
  family module; for example `context.rs`, `consistency.rs`,
  `canon_ratification.rs`, `plan_amendments.rs`, `export.rs`, or
  `import_hydration.rs`). Shared service state and helpers remain in
  `crates/spindle-adapters/src/sqlite/service.rs`.
- Change MCP tool/resource exposure:
  `crates/spindle-mcp/src/tools/catalog.rs` (registration), `profiles.rs`
  (profile membership), and `dispatch.rs` (service delegates). Authoring
  handlers live in `tools/authoring*.rs`; skills and journal helpers live in
  `tools/skills.rs` and `tools/journal.rs`. Router/shared state remains in
  `tools.rs`, and resources remain in `crates/spindle-mcp/src/resources.rs`.
  Family tests live under `tools/`; full pre-split `tools/list` snapshots
  for all profiles live in `tools/snapshots/`.

## Contributor guardrails

When you change architecture-sensitive code, keep these guardrails.

1. Do not move transport logic into `spindle-core`.
2. Do not bypass service-layer invariants from MCP handlers.
3. Put public tool/resource DTOs in `spindle-core`, not in `spindle-mcp`.
4. Keep validator findings structured and cache-aware.
5. Update docs and skill prompts when public behavior changes.
6. Run `cargo test -p spindle-core --test architecture_boundaries` after
   crate-boundary or DTO-placement changes.
7. Prefer branch-aware queries and avoid hidden project-wide scans unless
   explicitly required.

## First-hour onboarding checklist

Run this sequence when you start a new implementation task.

1. Read `README.md` for runtime and test commands.
2. Read this file end to end.
3. Locate affected DTOs in `spindle-core` and service paths in
   `spindle-adapters`.
4. Confirm any tool-surface impact in `spindle-mcp`.
5. Run targeted tests before and after edits.

## Related docs

| Doc | Covers |
|---|---|
| [Implementation brief](spindle-implementation-brief.md) | A shorter implementation snapshot |
| [Authoring supervisor](authoring-supervisor.md) | The authoring-run flow tool by tool: policies, staging hand-offs, the journal, and reader simulation |
| [Evolution design](spindle-evolution-design.md) | The design record and rationale for the editorial loop. This page supersedes it for current behavior |
| [Secret knowledge gating design](secret-knowledge-gating-design.md) | The circle-of-trust design, including follow-ups not yet built |
| [ADR 0001](adr/0001-canon-delta-classes.md), [ADR 0002](adr/0002-authoring-run-event-journal.md), [ADR 0003](adr/0003-plan-amendment-classes.md) | The one-way-door contracts: delta and amendment class vocabularies, and journal kinds and payloads |
| [Continuity quantity design](continuity-quantity-design.md), [Continuity timing design](continuity-timing-design.md) | The quantity and temporal continuity spine the editorial loop builds on |
| [Fiction anti-slop](fiction-anti-slop.md) | The anti-slop contract: shelf catalog, product rules, the writing-packet digest, and the critic and revise loop. The scanner and rewrite-from-beats contracts live in `spindle-core` under `style/antislop/` |
