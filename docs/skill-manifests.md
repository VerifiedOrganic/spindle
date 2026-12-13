[Spindle](../README.md) › [Docs](README.md) › Skill manifests

# Skill manifests

Every embedded skill declares the tools it needs in a manifest, and the build
and tests hold the skill prose, the manifests, the profiles, and the real tool
registry in agreement. This page is for contributors changing a skill, a
reference, or a profile.

| File | Role |
|---|---|
| `skills/<name>/manifest.toml` | The versioned dependency inventory for one of the 14 skill cores |
| `skills/profiles.toml` | Composes the 12 generated profiles from core and reference units |
| `tools/tool-dispositions.toml` | Freezes every shipped tool name with its classification and owner |
| `tools/generated-profiles.json`, `crates/spindle-mcp/src/tools/alignment/metadata.json` | Generated snapshots the tests compare against |

## Manifests

A manifest declares the skill's direct tool requirements, the skill cores it
requires, and the profiles it supports. Required skills contribute their
tools transitively. A skill that mentions a specialist skill in its prose does
not enable that specialist or add its tools.

### References

A `[[references]]` entry declares a unit that loads on its own: a name, a
Markdown path under `references/`, a trigger, its direct tools, and its
supported profiles. Loading a reference needs its own tools plus its owning
core's dependency closure.

The nested units are `spindle/setup`, `editor/style`, and five `scene-writer`
references: `scene-writer/authoring-runs`, `scene-writer/craft-and-voice`,
`scene-writer/drafting-packets`, `scene-writer/offloaded-generation`, and
`scene-writer/research-and-sources`. Load one with
`get_reference(name="spindle/setup")` or the URI
`bible://references/spindle/setup`. Craft and skill names keep working, and
lookups match exact embedded names with no filesystem access at runtime.

### Tool markers

Every tool named in core or reference prose needs a declaration, which may be
inherited, and an HTML `<!-- tool: name -->` marker. Unknown markers fail too.
Markers are inventory annotations, never alternate callable names. The scanner
is conservative on purpose and reads prose, code spans, and fenced examples,
so remove obsolete tool mentions instead of hiding them in negative examples.

## Profiles

`skills/profiles.toml` builds the profiles from core and reference units. The
build adds transitive skill dependencies and writes each unit's generated
profile membership into the embedded manifests. A manifest's own `profiles`
array is a membership assertion: `default` plus any specifically scoped
profiles such as `new-book`, `workflow-write`, `workflow-authoring`, and
`setup`. The `default` label means no startup setting, which starts
`workflow-write`. See [Tool profiles](tool-profiles.md) for names, enabled
units, compiler snapshots, and measured limits.

`get_skill` and `get_reference` report structured coverage (`covered`,
`required_profile`, `available_units`, `missing_capabilities`), and return a
profile-selection message when the session's profile doesn't cover the unit.
Reading a skill never grants capabilities or changes the profile.

## Load budgets

`skill_load_budgets` caps how much a skill costs to load. Token figures are
estimates at four bytes per token.

| Unit | Cap |
|---|---|
| `spindle` entry core, host-neutral | `<= 1,000` tokens, 4,000 bytes |
| `scene-writer` core, plus five on-demand references | `<= 2,500` tokens, 10,000 bytes |
| Every other skill core, nested reference, and craft reference in `references/*.md` | `<= 3,000` tokens, 12,000 bytes |

`skill_profile_alignment` also requires the `references/*.md` craft docs to
mention no tools.

## Tool dispositions

The [tool disposition ledger](../tools/tool-dispositions.toml) freezes every
shipped registry name. It records 189 tools, including 175 `retained`,
8 `compatibility`, and 6 `operator`.

| Classification | Rule |
|---|---|
| `retained` | Needs a skill or reference owner |
| `compatibility` | Has an explicit owner, or an `unowned` exclusion from `full`, plus replacement metadata |
| `operator` | CLI-only. Shipped as `spindle-mcp` subcommands, hidden from every model profile, refused by name on model transports, and never a skill dependency |

The ledger maps canonical replacements (`commit_scene`, `prepare_scene`,
`create_terms`, `update_character`, `list_changes`, `undo_change`, and others)
and tracks the remaining compatibility aliases (`batch_*`, `update_entity`).
See [Tool migration](tool-migration-r.md).

## What the build and tests check

The build checks TOML shape and version, names, duplicates, dependency cycles,
and reference confinement, including canonicalized paths. The skills crate
keeps no runtime dependencies.

The MCP tests check tool names against the real registry, forbid operator
dependencies, and check discovery and dispatch for every declared profile.
Negative fixtures cover an unavailable selection, a missing offload
dependency, a typo, an operator dependency, a missing marker, and a newly added
tool with no owner. Normal CI runs all of them.

```bash
cargo test -p spindle-skills
cargo test -p spindle-mcp alignment
cargo test -p spindle-mcp nested_skill_references_load
```

Metadata generated from the embedded manifests is compared with
`crates/spindle-mcp/src/tools/alignment/metadata.json`, and generated profiles
with `tools/generated-profiles.json`. After an intentional change to a
manifest or `profiles.toml`, regenerate both, review the diff, and run the test
again without the update variable:

```bash
SPINDLE_UPDATE_SKILL_SNAPSHOT=1 cargo test -p spindle-mcp metadata_matches_snapshot
```

Never edit generated metadata by hand.
