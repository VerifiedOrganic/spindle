[Spindle](../../../README.md) › [Contributing](../../../CONTRIBUTING.md) › SQLite migrations

# SQLite migrations

This folder holds the SQL migrations that build every Spindle database. Refinery
embeds them into the binary with `embed_migrations!` and applies them in
version order with `abort_missing` semantics: a migration file whose version is
below the last applied version, but which was never applied, stops an existing
workspace from opening.

The chain starts at `V0001`. Use `ls V*.sql` in this directory to see the
current chain. Two version numbers never existed.

| Missing | Why |
|---|---|
| `V0035` | Never created. When the deep-check cache migration was written, `V0036` had already shipped, so it became `V0039`. A `V0035` below the last applied version would make refinery refuse to open migrated workspaces. The header of `V0039__deep_check_cache.sql` records this |
| `V0046` | The unshipped `V0046` was renumbered to `V0048__canon_branch_and_relationship_idempotency.sql` because `V0047__model_call_attribution.sql` had already shipped, so `V0045` jumps to `V0047` |

## Adding a migration

> [!IMPORTANT]
> Versions form one strictly increasing chain. Always add the next number above
> the highest existing version, never a number below it, even to fill a gap.

Name the file `V<NNNN>__<what_it_does>.sql`, with a header comment saying what
it changes and why. The migration tests in
`crates/spindle-adapters/src/sqlite/repository/migrations/tests.rs` run with:

```bash
cargo test -p spindle-adapters
```
