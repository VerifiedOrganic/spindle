[Spindle](../README.md) › [Docs](README.md) › Tool response contracts

# Tool response contracts

Some tools return large structured results, and their full output schemas
would cost every client context on every connection. Generated profiles leave
those `outputSchema` entries out of `tools/list` and serve them on request as
versioned response contracts. The results themselves don't change.

## Which tools

`REFERENCED_OUTPUTS` lists 23 tools with large context, analysis,
alternatives, and style-card results:

`authoring_status`, `create_style_profile_from_markdown`,
`generate_alternatives`, `get_chapter_briefing`, `get_character_snapshot`,
`get_entity`, `get_scene_context`, `get_style_profile`, `get_writer_state`,
`import_analyze_character`, `import_analyze_narrative`,
`import_compute_final_state`, `import_consolidate_entities`,
`import_extract_entities`, `import_extract_world`, `import_status`,
`list_style_profiles`, `planning_advance`, `planning_begin`,
`planning_decide`, `planning_status`, `prepare_scene`, and
`refresh_style_profile`.

Their JSON results, input types, required and default rules, and service
validation are unchanged. Receipt schemas for scene save, revision, commit,
authoring save, and import start stay inline.

## Load a contract

Each omitted schema has a `spindle/responseContract` metadata entry on its tool
and a short link in its description. Load it only when a client needs the full
response shape:

| You want | Resource | Tool-only alternative |
|---|---|---|
| The index | `bible://contracts/tools/v1` | `get_reference(name="contracts/tools/v1")` |
| One tool's full JSON Schema | `bible://contracts/tools/v1/get_scene_context` | `get_reference(name="contracts/tools/v1/get_scene_context")` |

`list_skills` includes the reference index, and resource discovery includes
the index plus a named template; nothing preloads every schema. Resources
return JSON, with individual schemas as `application/schema+json`. The
`get_reference` route returns one Markdown document containing the full schema.

Contracts document schemas. They are not skill workflow units and grant no
access. Unknown versions, unknown names, and names shaped like path traversal
fail without reading project data. Contract reads make no model calls and
return no project data.

## Versioning

`v1` describes the current result envelopes. Its schemas come straight from
the cached typed descriptors after numeric-format and null-enum cleanup, not
from hand-written stubs, and known schema limitations stay visible in the
legacy schema inventory. Backward-compatible documentation and additions may
refine `v1`. A breaking change to a result envelope needs a new contract major
version and a compatibility adapter, which is planned. Leaving schema metadata
out of discovery never changes a result envelope.

## How the projection behaves

- It is cached for direct routers and idempotent for secondary proxies.
- Receipts keep their schemas, every input keyword other than descriptions
  stays exact, and other tool metadata is untouched.
- The generated `research_query` description names the configured research
  route.
- Internal unfiltered test and proxy routers keep the full, unprojected
  descriptors.
- The `get_reference` input description advertises the optional contract
  namespace.

Input discovery grows slightly to explain the loading routes, and full UTF-8
discovery shrinks substantially. `tools/profile-budgets.json` holds the
measured caps for each generated profile, and [Tool profiles](tool-profiles.md)
lists them.

Tests validate all 23 full schemas, resource and tool-only loading, invalid
names, projection idempotency and input preservation, a real structured
location read against its unchanged schema, proxy descriptor parity, HTTP and
stdio snapshots, and receipt preservation.
