[Spindle](../README.md) › [Docs](README.md) › Research library

# Research library

Each book can keep a research library in its own database
(`.spindle/spindle.db`): sources, notes about them, and claims with
provenance and confidence, all tagged. Scenes declare research tags, and
Spindle packs the matching research into the scene's context when you draft.

Research agents never write story prose. They gather, summarize, tag, cite, and
store facts that serve drafting. Adult research is allowed only as factual,
sourced, adult-only context, kept apart from general drafting.

```mermaid
flowchart LR
  ingest["research_query<br/>or research_ingest_report"] --> source["Source"]
  source --> note["Note"]
  note --> claim["Claim"]
  claim --> pack["research_pack_for_scene"]
  pack --> drafter["Drafting agent"]
```

## Tools

| Tool | What it does |
|---|---|
| `research_add_source` | Registers a source: title, author, publisher, URL, bibliographic notes, and tags |
| `research_add_note` | Stores a curated note linked to sources and tags |
| `research_add_claim` | Records a structured claim with provenance and confidence (`verified`, `unverified`, and so on) |
| `research_search` | Searches source `title`, `author`, and `publisher`, note text, claim text, and tags, ranked by the number of distinct query terms matched. Optional tag filters match normalized tags |
| `research_query` | Sends a request to the `research` route and stores the structured sources, notes, and claims it returns. Enforces `source_policy` and the explicit boundary |
| `research_ingest_report` | Parses a text report you supply into sources, notes, and claims |
| `research_plan_for_scene` | Compares a scene's `research_tags` with the library and says whether drafting should wait (`await_research`) |
| `research_pack_for_scene` | Gathers the sources, notes, and claims whose normalized tags match a scene into a research pack |
| `research_usage_for_scene` | Shows which claims and sources were surfaced for a scene |

`research_search` splits a query into lowercase alphanumeric terms. It treats
`-` and `_` as word separators and drops internal apostrophes, so
`supply-lines`, `supply_lines`, and `supply lines` match the same records.
`research_plan_for_scene` reports `missing_tags` by case-folded exact tag
equality.

`research_query` parses the agent's JSON and fails closed: malformed output
writes nothing to the database instead of storing partial results.
`source_policy` is `require_sources` or `allow_unsourced_leads`.

### Resources

All read-only:

- `bible://projects/{project_id}/research`
- `bible://projects/{project_id}/research/tags`
- `bible://projects/{project_id}/research/usage`
- `bible://projects/{project_id}/research/usage/{scene_id}`
- `bible://projects/{project_id}/research-log/{offset}/{limit}`

## Routing research

`research_query` uses the `research` route from `.spindle/config.toml`, or the
file `SPINDLE_CONFIG` names. With no agent bound, the built-in route refuses
with `no model configured for route 'research' - configure an agent in .spindle/config.toml`
rather than invent sources. Give it a default agent, and an explicit override
for adult factual research:

```toml
[[agents]]
id = "general-research"
name = "General research model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "research-model"
api_key_env = "RESEARCH_API_KEY"

[[agents]]
id = "explicit-research"
name = "Explicit/adult factual research model"
provider = "grok-cli"
endpoint = "grok"
model = "example-grok-model"
ratings = ["general", "teen", "mature", "explicit"]
agent_profile = "spindle-researcher"

[[routing]]
route = "research"
agent = "general-research"

[[routing]]
route = "research"
agent = "explicit-research"
rating = "explicit"
```

An explicit query needs the explicit override. Without one, Spindle fails
closed instead of using the default research agent. See
[Research routing](spindle-agent-config.md#research-routing).

### The safety frame

Every `research_query` prompt carries a fiction-research frame: the request is
factual research for a fictional book, for historical, cultural, legal, social,
technical, sensory, or setting accuracy. The frame forbids story prose,
real-world operational instructions, evasion tactics, exploitation guidance,
and actionable wrongdoing. Explicit research adds an adult-only,
consenting-adults frame.

## Example: a book set in 1970s Las Vegas

A general query:

| Step | Result |
|---|---|
| Query | "casino culture, hotel labor unions, music venues, and organized crime influence in 1970s Las Vegas" |
| Routed to | `general-research` |
| Source saved | "The Battle for Las Vegas: The Law vs. The Mob" |
| Note saved | "Mob ownership of casinos was heavily targeted by the FBI and Nevada Gaming Control Board throughout the 1970s." |
| Claim saved | "Federal investigators increased pressure on casino skim operations in the mid-1970s." (confidence: verified) |

An adult factual query, with `rating = "explicit"`:

| Step | Result |
|---|---|
| Query | "adult entertainment laws, social boundaries, and adult-only showgirl culture in 1970s Las Vegas" |
| Routed to | `explicit-research`. With no explicit research rule, Spindle fails closed |
| Source saved | "Las Vegas Showgirl History & Culture" |
| Note saved | "Showgirl entertainment in the 1970s transitioned to include both topless show performances and family-friendly spectacles, separated by strict venue/gaming room zoning." |
| Claim saved | "Topless showgirl revues in 1970s Las Vegas were restricted by municipal zoning to adult-only theater spaces." (tags: `explicit`, `adult`) |
