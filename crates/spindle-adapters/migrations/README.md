# SQLite migrations

Refinery `embed` migrations (currently **58 SQL files** spanning `V0001`–`V0060`),
applied in version order with `abort_missing` semantics.

- **`V0035` is intentionally absent:** it was never created. When the deep-check
  cache migration was written, `V0036` had already shipped, so it was numbered
  `V0039` instead — inserting a `V0035` below the last applied version would
  make refinery refuse to open already-migrated workspaces (see the header of
  `V0039__deep_check_cache.sql`).
- **`V0046` is intentionally absent:** unshipped `V0046` was renumbered to
  `V0048__canon_branch_and_relationship_idempotency.sql` after `V0047__model_call_attribution.sql`
  had already shipped (`V0045` jumps directly to `V0047`).
- **Policy:** migration versions form a strictly increasing linear chain; never
  insert a version below `V0060` (or the highest shipped number) — always append above it.
