[Spindle](../README.md) › Docs

# Spindle documentation

Set up Spindle for a book, connect your AI client, configure model routes, and
find out how the story bible, canon, and authoring runs work.

<table>
  <tr>
    <td width="33%" valign="top">
      <h3><a href="getting-started.md">Getting started</a></h3>
      Install <code>spindle-mcp</code>, create a book workspace, connect Claude Code, Codex, or Grok, and commit a first scene.
    </td>
    <td width="33%" valign="top">
      <h3><a href="concepts.md">Concepts</a></h3>
      Projects, the story bible, scenes and commits, canon and facts, branches, ratings and routes, and authoring runs.
    </td>
    <td width="33%" valign="top">
      <h3><a href="spindle-agent-config.md">Agent configuration</a></h3>
      Bind routes to model providers, set rating clearance, and look up every config key and <code>SPINDLE_*</code> variable.
    </td>
  </tr>
</table>

## Find what you need

| I want to | Read |
|---|---|
| Set up Spindle for the first time | [Getting started](getting-started.md) |
| Write with Codex as the host model | [Writing with Codex](codex.md) |
| Understand where a book's data lives and what to commit | [Project-local workspaces](project-local-workspaces.md) |
| Send drafting, review, or extraction to my own models | [Agent configuration](spindle-agent-config.md) |
| Draft mature or explicit scenes on a model cleared for them | [Per-rating routing](spindle-agent-config.md#per-rating-routing-explicit-content-offload) |
| Draft a stretch of chapters with checkpoints | [Authoring supervisor](authoring-supervisor.md) |
| Track, verify, and unstick a batch from the command line, or use the console | [Harness and console](spindle-harness-usage.md) |
| Keep a research library with sources and claims | [Research library](research-subsystem.md) |
| Learn a house style from my own Markdown prose | [Style profiles](local-markdown-style-profiles.md) |
| Review a complete draft and choose what to revise | [Whole-book review](book-review.md) |
| Pick a tool profile or see what each costs | [Tool profiles](tool-profiles.md) |
| Find a tool that was renamed or removed | [Tool migration](tool-migration-r.md) |
| Change Spindle itself | [Contributing](../CONTRIBUTING.md) |

## Guides

| Page | Covers |
|---|---|
| [Getting started](getting-started.md) | Install, `spindle-mcp init`, client setup, a first session, and troubleshooting |
| [Writing with Codex](codex.md) | The Codex MCP entry, the `$spindle` skill, profile switching, and getting good prose from the host model |
| [Project-local workspaces](project-local-workspaces.md) | The `.spindle/` layout, how Spindle finds it, overrides, `prose_path` rules, and Git conventions |
| [Authoring supervisor](authoring-supervisor.md) | Multi-chapter runs: modes, verification and revise passes, canon mining, checkpoints, the living outline, and run events |
| [Harness and console](spindle-harness-usage.md) | `spindle-harness` state and batch commands, and the HTTP-mode `/console` |
| [Research library](research-subsystem.md) | The `research_*` tools, sources, claims, tags, and source policy |
| [Style profiles](local-markdown-style-profiles.md) | Deriving style cards from Markdown, drift checks, revision patches, and versioning |

## Reference

| Page | Covers |
|---|---|
| [Agent configuration](spindle-agent-config.md) | `[[agents]]`, `[[routing]]`, route names, rating gates, providers including Venice and Grok CLI, CLI operator commands, and environment variables |
| [Tool profiles](tool-profiles.md) | Each generated profile's tools and byte and token cost, and `use_profile` |
| [Tool response contracts](tool-response-contracts.md) | Slim `outputSchema` projections and the `bible://contracts/tools/v1` resources |
| [Tool migration](tool-migration-r.md) | Removed profiles and tools, compatibility aliases, and CLI-only operator commands |
| [Fiction anti-slop](fiction-anti-slop.md) | The anti-slop scanner's shelves, limits, packet fields, and how style profiles adjust them |

## Work on Spindle

| Page | Covers |
|---|---|
| [Contributing](../CONTRIBUTING.md) | Toolchain, the CI suite, snapshot updates, and crate boundaries |
| [Architecture](spindle-architecture.md) | Crates, data model, routing and rating chokepoints, planning engine, and migration ledger |
| [Implementation brief](spindle-implementation-brief.md) | A short orientation to the workspace, MCP surface, and resources |
| [Skill manifests](skill-manifests.md) | `skills/<name>/manifest.toml`, `skills/profiles.toml`, tool closure, and load budgets |
| [Tool surface guards](tool-surface-guards.md) | Schema lints, closed-set enums, skill load budgets, and profile byte budgets |
| [Evaluations](../evals/README.md) | Anti-slop, prose and plan judges, continuity recall, and semantic continuity suites |
| [Migrations](../crates/spindle-adapters/migrations/README.md) | SQLite migration numbering and the intentional gaps |
| [Writing guide](writing-guide.md) | How to write and edit these docs |
| [Security policy](../SECURITY.md) | Reporting a vulnerability, HTTP mode, secrets, and path confinement |
| [Changelog](../CHANGELOG.md) | Every release's changes |

[`PRODUCT.md`](../PRODUCT.md) and [`DESIGN.md`](../DESIGN.md) at the repository
root govern the `/console` UI and serial-fiction workflows. Embedded skill
prompts live in root `skills/` ([why](spindle-skills/README.md)).

## Design records

Decision records and design documents explain why Spindle is shaped the way it
is. They record intent at the time they were written. Where the code has moved
on, the code and [Architecture](spindle-architecture.md) are right.

| Record | Decision or design |
|---|---|
| [ADR 0001](adr/0001-canon-delta-classes.md) | The canon delta classes and the ratification boundary |
| [ADR 0002](adr/0002-authoring-run-event-journal.md) | The authoring run event journal and its SSE stream |
| [ADR 0003](adr/0003-plan-amendment-classes.md) | Plan amendment classes and the living outline |
| [ADR 0004](adr/0004-initial-planning-ratification.md) | Premise, arc, and chapter planning ratification |
| [ADR 0005](adr/0005-independent-canon-extraction.md) | The independent canon event store and its cutover |
| [Authoring evolution](spindle-evolution-design.md) | The autonomous authoring loop and its model routes |
| [Planning engine](planning-engine-design.md) | Initial planning from premise to draft readiness |
| [Canon memory](canon-memory-design.md) | Canon events and layered derived memory |
| [Drafting and revision](drafting-and-revision-design.md) | Drafting packets, critique, and revision |
| [Continuity timing](continuity-timing-design.md) | Story time, pacing, and chronology checks |
| [Continuity quantities](continuity-quantity-design.md) | Quantity schemes, stock ledgers, and price checks |
| [Semantic continuity](semantic-continuity-design.md) | The experimental semantic continuity lane, off by default |
| [Secret knowledge gating](secret-knowledge-gating-design.md) | Keeping secrets out of the wrong point-of-view context |
| [Tool surface](tool-surface-design.md) | Profile slimming and the generated tool surface |
| [Serial fiction](serial-fiction-implementation.md) | Serial releases, reader memory, and the console |
