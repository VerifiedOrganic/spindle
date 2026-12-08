[Spindle](../README.md) › [Docs](README.md) › Writing guide

# Writing guide

Spindle's readers are novelists, operators wiring up models, and
contributors, and most of them hand these pages to an AI client that acts on
them. So a page has to say what it is for in its opening lines, show what
really happens, and be exact enough that nobody needs to ask. Follow this
guide whether you are a person or an agent editing the docs.

## Audiences

Write each page for a single reader. A page that tries to teach a novelist and
brief a contributor at once does neither well; split it.

| Document | Reader | Job of the page |
|---|---|---|
| `README.md` | A writer or developer deciding whether to try Spindle | What Spindle does for a book, what makes it different, and the fastest path to a first session |
| `docs/getting-started.md` | Someone setting Spindle up for the first time | Install, a book workspace, a connected client, and a first scene, with real output |
| `docs/concepts.md` | A user who wants the mental model | Projects, the story bible, scenes, canon, branches, ratings, routes, and runs |
| Guides (`docs/codex.md`, `docs/authoring-supervisor.md`, ...) | A user doing one job | Steps that work as written, and what to do when they don't |
| Reference (`docs/spindle-agent-config.md`, `docs/tool-profiles.md`, ...) | Someone looking up a setting, tool, or profile | Every option, exact and complete. Dry is fine |
| `docs/spindle-architecture.md`, `docs/adr/` | Contributors | Crate boundaries, data flow, and recorded decisions |
| `CONTRIBUTING.md` | Contributors | How to build, test, and land a change |
| Directory `README.md` files | A contributor opening that directory | What lives there, its rules, and how to test it |

## Page shapes

Reuse the shape for the kind of page you are writing.

| Kind | Starts with | Contains |
|---|---|---|
| Landing page (`README.md`, `docs/README.md`) | Name, one-line purpose, then the quickest route in | Real commands, and a way to reach every other page |
| Tutorial | Breadcrumb, a "you'll" table, and prerequisites | Numbered steps with real output, troubleshooting, next steps |
| Concept | Breadcrumb, a summary paragraph, an overview diagram | Tables for comparisons, a callout per gotcha |
| Reference | Breadcrumb and an index table | Exact syntax, each option's default, an example per entry |
| Guide | Breadcrumb and the goal in a sentence or an "if you want to" table | Steps that run as written, troubleshooting |
| Directory README | Breadcrumb and one line on what the directory holds | Layout, rules for special files, build and test commands |

Every page except `README.md` opens with a breadcrumb such as
`[Spindle](../README.md) › [Docs](README.md) › Page title`, with paths
relative to the page.

## Visual elements

| Element | Use it for | Rules |
|---|---|---|
| Callout (`> [!NOTE]`) | A fact that should change what the reader does | `NOTE` for context, `TIP` for a shortcut, `IMPORTANT` for a requirement, `WARNING` for a surprise, `CAUTION` for a risk to a manuscript or a secret. One per section at most |
| Mermaid diagram | Flows and relationships | One idea each, edges labeled with the real mechanism, nothing the code doesn't do |
| Table | Options, comparisons, fields, and choices | A real header on every column, since an empty header cell renders as a blank bar |
| `<details>` | Troubleshooting and FAQ | One question per entry, worded as the reader would ask it |
| Image | The README wordmark | SVG in `docs/assets/`, light and dark variants |

Release archives include `README.md`, where people read it as plain text, so
its quickstart has to make sense unrendered.

## Tone

Explain Spindle the way you would to a writer friend who is comfortable with
a terminal.

- Talk to the reader as "you", and write instructions as commands: "Run
  `spindle-mcp init`."
- Describe what Spindle does now in the present tense.
- Put the answer first. Whatever a heading promises, its first sentence
  delivers.
- Keep lists for steps and genuinely parallel items, and explain things in
  paragraphs.
- Use sentence-case headings with no "&", emoji, or redundant numbering.
- Lead with what a feature does for the book. Don't bury capabilities under
  setup detail.

## Exactness

- Spell identifiers exactly as the code does, in code spans: tools
  (`commit_scene`), profiles (`workflow-write`), routes (`draft`), config keys
  (`api_key_env`), environment variables (`SPINDLE_TOOL_PROFILE`), and paths.
- Take commands from a real run, and check flags against `spindle-mcp --help`
  at the commit you document.
- Paste real output, cut with `...` where long. Swap personal paths for
  neutral ones such as `~/books/my-book`. Never invent output.
- Count from the source (`tools/generated-profiles.json`, `skills/`, the
  migrations directory), not from another page.
- Separate what ships from what is planned, and label the planned part.
- Back every claim. "Fails closed" names the mechanism; "better prose" cites a
  measurement.
- Define a term on first use or link to [Concepts](concepts.md).

## Patterns to remove

Readers stop trusting prose that sounds generated. Remove these on sight.

- Setups that knock down a claim nobody made ("not just X, but Y"). Say Y.
- Warm-up phrases ("Let's dive in", "It's worth noting that"). Begin with the
  fact.
- A last line that repeats the paragraph.
- Words that add tone but no information: seamless, robust, powerful,
  comprehensive, cutting-edge, unlock, empower, leverage, delve.
- Triplets where one or two items would do.
- Em and en dashes joining clauses in prose. Use a period, comma, colon, or
  parentheses. Code spans are exempt.
- Decorative bold, and bullet lists that each start with a bold label and a
  colon.
- Sentences about the page instead of the subject ("This section describes").
- History in user docs: migration numbers (`V0059`), release numbers
  (`0.4.2`), PR letters, phase names. That belongs in `CHANGELOG.md`, git, and
  ADRs. The migrations README, the tool migration page, the architecture
  migration ledger, and eval set names are the exceptions.
- Piled-up hedges ("could potentially"). One qualifier, and only when the
  doubt is real.

## Files that are not docs

Some Markdown here is product content, a fixture, or a record. Editing it
changes what models see, breaks tests, or rewrites history.

| Path | Why |
|---|---|
| `skills/**` | Embedded skill prompts served to models through `get_skill` and `bible://skills/*`. Changes go through manifests, load budgets, and snapshots (see [Skill manifests](skill-manifests.md)) |
| `references/**` | Embedded craft references and the anti-slop catalog, compiled into the binary |
| `docs/adr/NNNN-*.md` | Accepted decisions are append-only. Supersede an ADR with a new one |
| `docs/*-design.md`, `docs/serial-fiction-implementation.md` | Design records. Source comments cite them by path and section, so keep their paths and headings |
| `CHANGELOG.md` | Release history |
| `testdata/**`, `crates/*/tests/**/fixtures/**` | Test fixtures read byte for byte |
| `docs/spindle-harness-seed.example.json` | Read by `spindle-harness` tests |

Code, skills, and other pages link to some living docs by path and heading.
Keep these stable, or update every reference in the same change:

| Doc | Pinned by |
|---|---|
| `docs/spindle-agent-config.md`, headings "Mixed-rating chapters" and "Import routes and content" | `spindle-core` and `spindle-adapters` comments, the config template `spindle-mcp` writes, and the `scene-writer` skill |
| `docs/spindle-agent-config.md`, headings "Per-rating routing (explicit content offload)" and "Explicit offload via Venice AI" | Links from `README.md` and `docs/README.md` |
| `docs/fiction-anti-slop.md`, heading "Packet fields" | `references/anti-slop-shelf-pack.v0.toml` |
| `docs/authoring-supervisor.md` | The `scene-writer` skill's drafting-packets reference |
| `docs/tool-migration-r.md` | `tools/tool-dispositions.toml` |

## Checklist

1. Run each documented command again, or check it against `--help`.
2. Resolve every relative link and anchor.
3. Read the rendered page on GitHub or in a local preview. Links can all
   resolve on a page whose first screen still reads badly.
4. Read it as its reader, and delete sentences that tell them nothing.
5. Search for dashes, bold label lists, stale counts, and personal paths
   before you commit.
