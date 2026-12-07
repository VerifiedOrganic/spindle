# Schema and discovery guards

The guard infrastructure inspects the finalized public `Tool` values after the
input and output sanitizers, with no runtime schema mutation. It preserves the
existing strict-client tests and all `tools/list` snapshots.

`cargo test -p spindle-mcp quality` covers:

- `tool_schema_lint`: validates every advertised input/output schema against its
  JSON-Schema meta-schema, checks each profile against its explicit discovery projection, and records current
  compatibility-catalog descriptive debt with tool names and JSON pointers.
- Description checks on every nested/optional property, including local `$ref`
  targets. The walker follows schema keywords, visits distinct pointer nodes,
  escapes property names and terminates on cycles. Unresolved/external refs are
  diagnostic findings; the validator has HTTP/file retrieval features disabled.
- Empty and field-name-only descriptions (`placeholder_description`), emitted
  implementation jargon (`implementation_jargon`), and provider-specific research
  promises (`provider_promise`) are enforced at zero findings across the entire
  catalog. String fields named `mode`, `status`, `action`, or ending in `_policy`
  without enums are review candidates, not proof that those fields should have
  closed vocabularies.
- `crates/spindle-mcp/src/tools/quality/closed-fields.json` explicitly identifies
  the closed enum fields (`prepare_scene` `/properties/intent`,
  `authoring_execute_next`, `authoring_prepare_run`, and `authoring_start_run`
  including `/properties/draft_mode`); missing schema fields or enums fail
  `tool_schema_lint` immediately, and `closed_set_enum_values_round_trip_through_parsers`
  verifies that every advertised enum value and compatibility alias round-trips
  through `parse_arguments` and `serde_json`.
- `skill_load_budgets` (in `crates/spindle-mcp/src/tools/quality/tests.rs`): enforces
  the token/byte caps and content rules for `skills/spindle/SKILL.md` (4 KB),
  `skills/scene-writer/SKILL.md` (10 KB), every other skill/reference (12 KB), and
  all `references/*.md` craft docs (12 KB).
- `profile_token_budgets`: checks explicit current profile ceilings. Synthetic
  tests independently reject oversized inputs, descriptions and outputs. The
  strict canonical helper has no exemption path and rejects per-tool discovery
  over 4,096 bytes as well as descriptive lint.
- `http_profile_discovery_matches_registry_budgets`: initializes a real loopback
  HTTP MCP session for each current profile using the shared server handler and
  asserts identical ordered tool values and byte measurements. Requests have
  timeouts; session cancellation and a task guard clean up on every exit.

`tools/profile-budgets.json` is shared by Rust and
`tools/profile_snapshot_probe.py`. It separates the **current compatibility
ceilings** from the **future canonical acceptance ceilings** in the design.
Compact UTF-8 tool-array bytes are authoritative; token estimates are
`ceil(bytes / 4)`. Input-only measurement includes name, description and input
schema. Full measurement includes advertised outputs. The live isolated stdio
probe checks the same ceilings plus exact registry snapshots and per-tool growth
on mismatch. The live probe also asserts unknown startup profiles are rejected before data
access; direct unknown-profile routers fail closed.

The current long-form catalogs are not lint-clean and do not meet canonical size
targets. `crates/spindle-mcp/src/tools/quality/legacy-schema-inventory.json` is
a generated diagnostic inventory of their findings, not a waiver accepted by the
strict canonical helper. Normal tests compare it exactly, so new, moved, or
removed findings need review. Even after R+1 removed the legacy profiles, the
generated catalogs continue to retain `legacy-schema-inventory.json` under
`tool_schema_lint` until canonical schema cleanup completes. Do not copy its
findings into canonical exemptions.

After an intentional schema change, regenerate with
`SPINDLE_UPDATE_SCHEMA_INVENTORY=1 cargo test -p spindle-mcp tool_schema_lint`,
inspect the pointer/rule diff, and rerun without the update setting. This does
not update discovery snapshots or authorize a budget increase. Intentional
public surface changes still require same-PR snapshot updates and a changelog.
Generated profiles carry measured compatibility ceilings in
`tools/profile-budgets.json`, while stricter canonical byte ceilings are tracked
separately.

Generated discovery now applies an explicit output-schema policy for large
results; full contracts remain optional resources/references. Compatibility
inventory still checks the complete legacy descriptors. A separate projection
boundary test preserves all input validation keywords, receipts and unrelated
metadata, and real HTTP/proxy/stdio checks use the same projected descriptors.
See `docs/tool-response-contracts.md` for the v1 loading routes and limits.
