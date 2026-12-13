[Spindle](../README.md) › [Docs](README.md) › Concepts

# Concepts

Spindle is an MCP server that stores a book's story bible and manuscript in
SQLite and gives an AI client the context it needs for one scene at a time.
The client writes; Spindle assembles context, checks what comes back, and
keeps every change on a branch you can inspect, compare, and undo.

```mermaid
flowchart LR
  client["AI client"]
  subgraph store["Book workspace (.spindle/spindle.db)"]
    direction TB
    bible["Story bible<br/>characters, places, rules,<br/>plot lines, promises, facts"]
    ms["Manuscript<br/>books, chapters, scenes"]
    queues["Staging queues<br/>canon deltas, plan amendments"]
  end
  client -->|"prepare_scene: context packet"| store
  client -->|"commit_scene: findings"| store
  store -.->|"rating-cleared routes"| models["Your models (optional)"]
```

- [Projects and the manuscript](#projects-and-the-manuscript)
- [The story bible](#the-story-bible)
- [Facts and their scope](#facts-and-their-scope)
- [Writing a scene](#writing-a-scene)
- [Continuity checks](#continuity-checks)
- [Planning and canon you approve](#planning-and-canon-you-approve)
- [Branches and save points](#branches-and-save-points)
- [Ratings and model routes](#ratings-and-model-routes)
- [Authoring runs](#authoring-runs)
- [Profiles and skills](#profiles-and-skills)

## Projects and the manuscript

A workspace can hold several projects, and a session works on one active
project at a time (`set_active_project`).

| Term | Meaning |
|---|---|
| Workspace | The `.spindle/` folder in a book folder, holding the database, `config.toml`, artifacts, and runtime files. See [Project-local workspaces](project-local-workspaces.md) |
| Project | A story world and its series. Holds the story bible, the reader contract, and every book |
| Book | A numbered volume in a project |
| Chapter | A numbered chapter in a book, with an optional plan, outline, and summary |
| Scene | The unit of drafting and commit: prose plus its point-of-view character, location, content rating, beats, and state changes |
| Reader contract | The project's promise to its reader, its style notes, and its content boundaries |
| Writer state | Where you left off: the active project, branch, and position, returned by `get_writer_state` |

## The story bible

The story bible is every typed record the drafting context draws on.

| Area | Records |
|---|---|
| People | Characters with psychology and voice profiles, relationships, character states over time, character arcs, and what each character knows |
| World | Locations and exits, factions, religions, economies, terms, world rules, calendars, and quantity schemes such as currencies and stock |
| Story | Plot lines, conflicts, themes, motifs, narrative promises to the reader, and timeline events |
| Pacing | Pacing configuration and curves, chapter plans, beat annotations, and chapter summaries |
| Research | Sources, notes, claims, and tags in a project-local research library |

Every record lives on a branch. A read on a child branch sees the parent's
records plus the child's own changes.

## Facts and their scope

A canonical fact is a keyed statement about the story, such as a character's
eye color or the fuel left in a ship. Each fact declares a scope:

| Scope | Behavior | Example |
|---|---|---|
| `invariant` | Holds for the whole story. A contradiction is a continuity finding | "Mara's eyes are grey." |
| `evolving` | Changes over time. Committing a new value for the same key supersedes the old one instead of contradicting it | "The ship has 40% fuel." |
| `conditional` | Holds only under a stated condition | "The ward holds while the bell rings." |

A fact can also be secret, known only to the characters you name. Spindle
leaves a secret out of a scene's context unless someone who knows it is
present, and flags dialogue or narration that leaks it to someone who doesn't.

## Writing a scene

A scene goes through three steps, and the client does the writing:

1. `prepare_scene` returns a bounded context packet: who is present, the
   location, facts in force, overdue promises, style directives, curated voice
   samples, and the tail of the recent prose.
2. The client writes the scene. By default your AI client writes it, so
   Spindle needs no model of its own.
3. `commit_scene` saves the prose and its continuity package (character state
   changes, facts, relationship changes, beats, and an optional chapter
   summary) in one transaction, then returns findings. Long prose can come
   from a file in the book folder through `prose_path` instead of inline
   `full_text`.

Every saved draft records its authorship. Prose an AI wrote or revised is saved
with `authorship: "assistant"`; prose generated through one of Spindle's own
routes carries a generation receipt.

> [!TIP]
> Save a few passages you like with `save_voice_anchor`. `prepare_scene`
> includes them as voice samples, which keeps the voice steadier than
> describing it.

## Continuity checks

Spindle runs two kinds of checks.

| Kind | What it covers | When it runs |
|---|---|---|
| Deterministic | Story clocks and chronology, quantities and prices, world rules, voice drift, retcons against earlier scenes, and stock AI prose patterns (the anti-slop scanner) | On every save and commit, and in `check_consistency` |
| Model-assisted | Deep consistency review, semantic continuity, and a dual-persona craft review | On request (`check_consistency` with `deep_check: true`, `run_dual_persona_review`) or at run checkpoints |

Model-assisted checks need a configured route and run as background jobs. The
first call returns `status: "in_progress"` with a `job_id`; repeat the same
call to collect the result.

## Planning and canon you approve

Spindle proposes; you decide. Three kinds of work wait for an explicit human
decision and never apply themselves.

| Queue | What lands there | Decide with |
|---|---|---|
| Planning sessions | A new book's premise, arcs, and chapter plans, one gated level at a time | `planning_status`, `planning_decide` |
| Canon deltas | Facts, state changes, and relationships mined from committed scenes, each with a quote from the prose as evidence | `list_canon_deltas`, `decide_canon_deltas` |
| Plan amendments | Changes to not-yet-drafted chapter plans when the drafted story has moved away from them | `list_plan_amendments`, `decide_plan_amendments` |

An applied canon delta goes through the same write tool you would have called
by hand, so mining opens no new write path. A plan amendment is refused if its
chapter already has a drafted scene. The `new-book` and `canon-steward` skills
teach these workflows.

## Branches and save points

| Tool | Use it to |
|---|---|
| `create_branch`, `switch_branch` | Try an alternate path without touching the main line |
| `diff_branches`, `merge_branch` | Compare a branch with its parent and bring changes across |
| `create_save_point`, `restore_save_point` | Mark a known-good state and return to it |
| `list_changes`, `undo_change` | List history receipts and see how each one can be undone. Scene continuity changes roll back through a save point, not `undo_change` |

## Ratings and model routes

Spindle can send some work to models you configure: drafting, extraction,
canon mining, review, reader simulation, line edits, replanning, embeddings,
and more. Each kind of work is a named route (`draft`, `mine`, `review`, ...),
and each route is bound to an agent in `.spindle/config.toml`.

Every scene has a content rating: `general`, `teen`, `mature`, or `explicit`.
Every agent declares the ratings it is cleared for. Seven routes carry scene
prose (`draft`, `mine`, `extract`, `line_edit`, `reader_sim`, `review`,
`continuity_semantic`), and all of them pass through one gate that checks the
agent's clearance against the scene's rating before any prose leaves the
process. When no cleared agent exists, the pass is skipped and reported as
skipped. It never falls back to an uncleared model.

> [!IMPORTANT]
> Selecting a model in your AI client does not change Spindle's routes.
> Reviews, reader simulation, and canon mining use the agents in
> `.spindle/config.toml`. See [Agent configuration](spindle-agent-config.md).

## Authoring runs

An authoring run drafts a range of chapters with the `authoring_*` tools. Each
call to `authoring_execute_next` advances one bounded step:

```mermaid
flowchart TB
  subgraph scene["Each scene"]
    direction LR
    draft["Draft"] --> verify["Verify"] --> commit["Commit"] --> mine["Mine canon"] --> annotate["Annotate beats"]
    verify -.->|"findings: revise, up to 2 passes"| draft
  end
  subgraph chapter["Each chapter"]
    direction LR
    summarize["Summarize chapter"] --> replan["Propose plan amendments"]
  end
  scene --> chapter --> checkpoint["Checkpoint every checkpoint_interval chapters"]
```

Verify, mining, and replanning are opt-in per run. In the default `hybrid`
mode, a draft step hands the scene back to your AI client to write and save
with `authoring_save_scene_draft`. Checkpoints pause the run for review, either
by you (`manual`) or automatically (`auto_advisory`, `auto_strict`). Run state
lives in SQLite, so a run resumes where it stopped. See [Authoring
supervisor](authoring-supervisor.md).

## Profiles and skills

Each tool schema a server exposes costs the client context, so Spindle groups
tools into profiles. `workflow-write` is the default, `full` exposes every
model-facing tool, and `use_profile` switches a running session without
reconnecting. [Tool profiles](tool-profiles.md) lists the available profiles
and their tool counts.

Skills are workflow instructions embedded in the binary. The `spindle` entry
skill routes to the right specialist (`scene-writer`, `new-book`,
`canon-steward`, and others), which the client loads with `get_skill` or as a
`bible://skills/*` resource.
