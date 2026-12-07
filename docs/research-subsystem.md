# Spindle Research Subsystem

This document describes the design, routing mechanisms, safety boundaries, and ingest workflows of Spindle's project-local Research Subsystem.

## Architecture & Core Principle

The Research Subsystem is a project-local research library backed by SQLite (stored at `.spindle/spindle.db`).

**Core Principle:** Research agents do not write story prose. They gather, summarize, tag, cite, and store factual research to serve scene drafting. Explicit/adult research is allowed only as factual, sourced, adult-only context, and is kept separate from general/non-explicit drafting.

```mermaid
graph TD
    A[research_query / Ingest] --> B(Research Source)
    B --> C(Research Note)
    C --> D(Research Claim)
    D --> E[research_pack_for_scene]
    E --> F[Drafting Agent]
```

## Config Routing (`route = "research"`)

Support for the `"research"` route is fully integrated with the model router configuration in project-local `.spindle/config.toml` (or an explicit `SPINDLE_CONFIG` override).

### Configuration Example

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

## 1970s Las Vegas Book Example

Below are practical research queries for a historical fiction project set in 1970s Las Vegas:

### 1. General Research Query
- **Query:** "casino culture, hotel labor unions, music venues, and organized crime influence in 1970s Las Vegas"
- **Behavior:** Routed to the `general-research` agent.
- **Factual result saved:**
  - **Source:** "The Battle for Las Vegas: The Law vs. The Mob"
  - **Note:** "Mob ownership of casinos was heavily targeted by the FBI and Nevada Gaming Control Board throughout the 1970s."
  - **Claim:** "Federal investigators increased pressure on casino skim operations in the mid-1970s." (confidence: verified)

### 2. Explicit/Adult Factual Query
- **Query:** "adult entertainment laws, social boundaries, and adult-only showgirl culture in 1970s Las Vegas"
- **Behavior:** Routed to the `explicit-research` agent (with `rating = "explicit"`). If no explicit research route is configured, Spindle fails closed instead of using the default research route.
- **Factual result saved:**
  - **Source:** "Las Vegas Showgirl History & Culture"
  - **Note:** "Showgirl entertainment in the 1970s transitioned to include both topless show performances and family-friendly spectacles, separated by strict venue/gaming room zoning."
  - **Claim:** "Topless showgirl revues in 1970s Las Vegas were restricted by municipal zoning to adult-only theater spaces." (tags: `explicit`, `adult`)

## Subsystem Tools (9) & Resources

1. **`research_add_source`**: register a factual source record (title, author, publisher, URL, bibliographic notes, tags).
2. **`research_add_note`**: store curated factual notes linked to sources and tags.
3. **`research_add_claim`**: record structured claims with provenance and confidence (`verified` | `unverified`, etc.).
4. **`research_search`**: splits multi-word queries into lowercase alphanumeric terms (treating `-` and `_` as word separators and stripping internal apostrophes so `supply-lines`, `supply_lines`, and `supply lines` match identically), searches across source `title`, `author`, `publisher`, note text, claim text, and tags, and ranks results by distinct matched terms; optional tag filters match normalized tags.
5. **`research_query`**: dispatches prompts to `route = "research"`, parses structured JSON sources/notes/claims **fail-closed** (malformed/unparseable output fails cleanly with zero DB writes rather than storing partial junk), enforces `source_policy` (`require_sources` vs `allow_unsourced_leads`), and enforces explicit boundaries.
6. **`research_ingest_report`**: parses an operator-supplied text report into structured SQLite sources/notes/claims.
7. **`research_plan_for_scene`**: compares scene `research_tags` against the library (`missing_tags` currently uses case-folded exact tag equality) and indicates whether drafting blocks with `await_research`.
8. **`research_pack_for_scene`**: gathers normalized-tag-matched sources, notes, and claims into a scene research pack.
9. **`research_usage_for_scene`**: inspects which research claims and sources were surfaced for a scene.

Read-only MCP resources: `bible://projects/{project_id}/research`,
`bible://projects/{project_id}/research/tags`,
`bible://projects/{project_id}/research/usage`,
`bible://projects/{project_id}/research/usage/{scene_id}`, and
`bible://projects/{project_id}/research-log/{offset}/{limit}`.

Every `research_query` prompt includes a mandatory fiction-research safety
frame: the request is factual research for a fictional book project, intended
for historical, cultural, legal, social, technical, sensory, or setting
accuracy. The frame also forbids story prose, real-world operational
instructions, evasion tactics, exploitation guidance, and actionable
wrongdoing. Explicit-rated research adds an adult-only consenting-adults frame
and rejects fallback to the unrated research route.
