[Spindle](../README.md) › [Docs](README.md) › Tool surface guards

# Tool surface guards

The guards inspect the final public `Tool` values, after the input and output
sanitizers, and change nothing at runtime. They catch schema errors, vague
descriptions, open vocabularies that should be closed, and catalogs that grow
past their budgets. The strict-client tests and every `tools/list` snapshot
still apply alongside them.

## The checks

`cargo test -p spindle-mcp quality` runs:

| Test | What it enforces |
|---|---|
| `tool_schema_lint` | Every advertised input and output schema validates against its JSON Schema meta-schema, and each profile matches its explicit discovery projection. Records the compatibility catalog's descriptive debt with tool names and JSON pointers |
| Description checks | Every nested and optional property has a description, including local `$ref` targets |
| Closed fields | The fields in `closed-fields.json` exist and have enums |
| `closed_set_enum_values_round_trip_through_parsers` | Every advertised enum value and compatibility alias round-trips through `parse_arguments` and `serde_json` |
| `skill_load_budgets` | Size caps and content rules for skills and references |
| `profile_token_budgets` | Each profile's current ceilings |
| `http_profile_discovery_matches_registry_budgets` | A real loopback HTTP session per profile returns the same ordered tools and byte sizes as the registry |

### Description checks

The walker follows schema keywords, visits each distinct pointer once, escapes
property names, and stops on cycles. Unresolved or external refs are reported
as findings; the validator has HTTP and file retrieval turned off.

Three rules must have zero findings across the whole catalog:

| Rule | Catches |
|---|---|
| `placeholder_description` | Empty descriptions, or ones that only repeat the field name |
| `implementation_jargon` | Implementation jargon in emitted descriptions |
| `provider_promise` | Provider-specific promises in research descriptions |

String fields named `mode`, `status`, or `action`, or ending in `_policy`,
without an enum are flagged for review. That is not proof they need a closed
vocabulary.

### Closed fields

`crates/spindle-mcp/src/tools/quality/closed-fields.json` lists the fields
that must have closed enums: `prepare_scene` `/properties/intent`, and fields
on `authoring_execute_next`, `authoring_prepare_run`, and
`authoring_start_run`, including `/properties/draft_mode`. A missing field or
enum fails `tool_schema_lint` immediately.

### Skill load budgets

`skill_load_budgets`, in `crates/spindle-mcp/src/tools/quality/tests.rs`,
enforces token and byte caps and content rules:

| File | Cap |
|---|---|
| `skills/spindle/SKILL.md` | 4 KB |
| `skills/scene-writer/SKILL.md` | 10 KB |
| Every other skill and reference | 12 KB |
| `references/*.md` craft docs | 12 KB |

See [Skill manifests](skill-manifests.md#load-budgets) for the token figures.

### Profile budgets

`profile_token_budgets` checks each profile's current ceilings, and synthetic
tests separately reject oversized inputs, descriptions, and outputs. The
strict canonical helper has no exemption path: it rejects any tool whose
discovery entry exceeds 4,096 bytes, and any descriptive lint finding.

`http_profile_discovery_matches_registry_budgets` uses the shared server
handler. Its requests have timeouts, and session cancellation plus a task
guard clean up on every exit path.

## Budgets file

Rust tests and `tools/profile_snapshot_probe.py` share
`tools/profile-budgets.json`. It keeps two sets of ceilings apart: the current
compatibility ceilings, and the stricter canonical acceptance ceilings from
the design.

- Compact UTF-8 bytes of the tool array are authoritative. Token estimates are
  `ceil(bytes / 4)`.
- Input-only measurement covers name, description, and input schema. Full
  measurement adds advertised outputs.
- The live, isolated stdio probe checks the same ceilings, exact registry
  snapshots, and per-tool growth on a mismatch. It also checks that unknown
  startup profiles are rejected before data access; directly built
  unknown-profile routers fail closed.

## The legacy schema inventory

The long-form catalogs are not yet lint-clean and don't meet the canonical
size targets. `crates/spindle-mcp/src/tools/quality/legacy-schema-inventory.json`
is a generated inventory of their findings, not a waiver the strict canonical
helper accepts. Normal tests compare it exactly, so any new, moved, or removed
finding needs review. The generated catalogs keep this inventory under
`tool_schema_lint` until canonical schema cleanup is done. Don't copy its
findings into canonical exemptions.

After an intentional schema change, regenerate it, review the pointer and
rule diff, and run the test again without the update variable:

```bash
SPINDLE_UPDATE_SCHEMA_INVENTORY=1 cargo test -p spindle-mcp tool_schema_lint
```

That updates neither the discovery snapshots nor any budget. Intentional
public surface changes still need snapshot updates and a changelog entry in
the same pull request.

## Output schema projection

Generated discovery leaves large output schemas out by an explicit policy, and
the full contracts stay available as resources and references; see
[Tool response contracts](tool-response-contracts.md). The compatibility
inventory still checks the complete descriptors. A separate projection
boundary test preserves every input validation keyword, receipt, and unrelated
metadata, and the HTTP, proxy, and stdio checks use the same projected
descriptors.
