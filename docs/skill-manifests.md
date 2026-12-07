# Skill manifest alignment

`skills/<name>/manifest.toml` is the versioned dependency inventory for each of
the 14 embedded skill cores. A manifest declares its direct tool requirements,
required skill cores, and currently supported profiles. Dependencies contribute
their transitive tool requirements. Routing to a specialist skill in prose does
not automatically enable that specialist or union its tools into the entry skill.

`[[references]]` declares an independently loadable unit with a name, Markdown
path under `references/`, trigger, direct tools, and supported profiles. Loading a
reference requires both its tools and its owning core's dependency closure.
The nested units are `spindle/setup`, `editor/style`, and the five `scene-writer`
references (`scene-writer/authoring-runs`, `scene-writer/craft-and-voice`,
`scene-writer/drafting-packets`, `scene-writer/offloaded-generation`, and
`scene-writer/research-and-sources`); load them with
`get_reference(name="spindle/setup")` or the equivalent
`bible://references/spindle/setup` URI. Existing craft names and skill names remain
valid. Lookups match exact embedded names, with no runtime filesystem access.

The build checks TOML shape/version, names, duplicates, dependency cycles and
reference confinement (including canonicalized paths). The skills crate retains
no runtime dependencies. MCP tests validate tool names against the actual
registry, forbid operator dependencies, and check both discovery and dispatch
availability for every declared profile. Every named tool mention in core or
reference prose needs a declaration (possibly inherited) and an HTML
`<!-- tool: name -->` marker. Unknown markers fail too. Markers are inventory
annotations, never alternate callable names. This deliberately conservative
scanner covers prose, code spans, and fenced examples; remove obsolete tool
mentions instead of concealing them behind negative examples.

`skills/profiles.toml` composes the 12 generated workflow profiles from core and
reference units. The build includes transitive skill dependencies and appends
generated profile membership to embedded manifests. Authored `profiles` arrays
in manifests declare profile membership assertions (now `default` plus any
specifically scoped profiles such as `new-book`, `workflow-write`,
`workflow-authoring`, `setup`). The unset `default` label
means no startup setting (`workflow-write`). See [profile selection and measurements](tool-profiles.md)
for names, enabled units, static compiler snapshots and measured limits.
The `spindle` entry core is host-neutral (`<= 1,000` estimated tokens / 4,000 bytes),
`scene-writer` core is split into core (`<= 2,500` estimated tokens / 10,000 bytes)
plus five on-demand references, and every other skill core, nested reference,
and global craft reference under `references/*.md` is capped at `<= 3,000`
estimated tokens / 12,000 bytes (`skill_load_budgets`). `references/*.md` craft
docs are also enforced tool-free by `skill_profile_alignment`. `get_skill` and
`get_reference` report structured profile
coverage metadata (`covered`, `required_profile`, `available_units`,
`missing_capabilities`) and return a profile-selection message when the active
session profile does not cover the requested unit. Reading a skill never grants
new capabilities or mutates the active profile.

`tools/tool-dispositions.toml` freezes every currently shipped registry name (188
tools: 174 `retained`, 8 `compatibility`, 6 `operator`).
Retained entries need a skill/reference owner; compatibility entries have an
explicit owner (or `unowned` exclusion from `full`) and replacement metadata;
operator entries cannot become skill
dependencies. Operator entries are CLI-only: their commands are shipped in
`spindle-mcp`, hidden from every model profile, and denied by name on model
transports. See [release R/R+1 migration](tool-migration-r.md). The disposition
ledger maps canonical replacements (`commit_scene`, `prepare_scene`,
`create_terms`, `update_character`, `list_changes`, `undo_change`, etc.) and
explicitly tracks remaining compatibility aliases (`batch_*`, `update_entity`).

Run `cargo test -p spindle-skills`, `cargo test -p spindle-mcp alignment`, and
`cargo test -p spindle-mcp nested_skill_references_load`. Metadata is generated
from embedded manifests and compared to
`crates/spindle-mcp/src/tools/alignment/metadata.json`, while generated profiles
are checked against `tools/generated-profiles.json`. After an intentional
manifest or `profiles.toml` change, regenerate both snapshots with
`SPINDLE_UPDATE_SKILL_SNAPSHOT=1 cargo test -p spindle-mcp metadata_matches_snapshot`,
inspect the diff, and run the test without the update setting. Never hand edit
generated metadata. Normal workspace CI runs all these tests; negative fixtures
cover unavailable selection, missing offload dependency, typo, operator dependency,
missing marker, and a newly added unowned tool.
