# Optional full response contracts

Generated profiles omit `outputSchema` for an explicitly selected set of large
context, analysis, alternatives and style-card results (`23` tools in
`REFERENCED_OUTPUTS`, including `prepare_scene` and the `planning_*` tools).
Actual JSON results, input types, required/defaulting rules and service
validation are unchanged. Scene save, revision, commit, authoring-save and
import-start receipt schemas stay inline. The unset default is the generated
`workflow-write` profile; `R+1` removed the legacy full-descriptor profiles and
`legacy-all` in `0.4.0`.

Each omitted schema has a `spindle/responseContract` tool metadata entry and a
short description link. Load it only when a client needs the full response shape:

- Resource index: `bible://contracts/tools/v1`.
- Full JSON Schema: `bible://contracts/tools/v1/get_scene_context`.
- Tool-only index: `get_reference(name="contracts/tools/v1")`.
- Tool-only full schema: `get_reference(name="contracts/tools/v1/get_scene_context")`.

`list_skills` includes the reference index, and resource discovery includes the
index plus a named template. It does not preload every schema. Resources return
JSON (individual schemas use `application/schema+json`); the existing reference
output shape returns one Markdown document containing the full schema. Contract
references are schema documentation, not skill workflow units or access grants.
Unknown versions, names and traversal-shaped names fail without project reads.

V1 describes the current result envelopes. The full schemas come directly from
the cached typed legacy descriptors after numeric-format/null-enum sanitation;
there is no hand-maintained stub. Existing schema limitations remain visible in
the legacy diagnostic inventory. Backwards-compatible documentation/additions
may refine v1; a breaking result-envelope change requires a new contract major
version and the planned compatibility adapter. Merely omitting discovery schema
metadata never changes a result envelope.

The projection is cached for direct routers and idempotent for secondary proxies.
Receipts retain their schemas, all non-description input keywords remain exact,
and other tool metadata stays intact. Generated `research_query` describes the
configured research route, while internal unfiltered test/proxy routers retain
full unprojected descriptors. The get-reference input description advertises
the optional contract namespace.

Input discovery grows slightly to explain the optional loading routes; full
UTF-8 discovery shrinks substantially. Measured generated-profile caps live in
`tools/profile-budgets.json`.

Tests validate all 23 full schemas (`authoring_status`,
`create_style_profile_from_markdown`, `generate_alternatives`,
`get_chapter_briefing`, `get_character_snapshot`, `get_entity`,
`get_scene_context`, `get_style_profile`, `get_writer_state`,
`import_analyze_character`, `import_analyze_narrative`,
`import_compute_final_state`, `import_consolidate_entities`,
`import_extract_entities`, `import_extract_world`, `import_status`,
`list_style_profiles`, `planning_advance`, `planning_begin`, `planning_decide`,
`planning_status`, `prepare_scene`, `refresh_style_profile`), resource/tool-only
loading and invalid names, projection idempotency and input preservation, an
actual unchanged structured location read against its schema, proxy descriptor
parity, HTTP/stdio snapshots, and receipt preservation. Optional contract reads
expose schema metadata only; they perform no model calls and contain no project
data.
