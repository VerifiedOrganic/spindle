# Supervised Authoring Runs and Canon Mining

Load this reference when drafting a scene inside a supervised multi-chapter authoring run (`authoring-supervisor`) or handing off post-commit canon mining (`canon-steward`).

## 1. Host Drafting Inside an Authoring Run

Explicit drafts and revisions always use a cleared `draft` route. For other ratings in default `hybrid` mode, `authoring_execute_next` pauses at `draft book scene X.Y` and returns a host-draft instruction.

1. **Check the host offer**. For a host replacement or any other host offer with an ID, pass the current `handoff_id` from `authoring_execute_next` to `authoring_save_scene_draft`. For an ordinary host save, omit `handoff_id` when the tool returns none.
   - If the handoff is stale, discard the old reply, call `authoring_execute_next` for the current offer, and draft fresh prose if it returns a host offer. Saving the replacement manuscript consumes its ID. If publication is interrupted, call `authoring_execute_next` on the same run first so Spindle can publish the verified save.
2. **Draft immediately**. A host-draft instruction means write and save the scene now using the context packet. Call `prepare_scene` first to load `drafting_packet_v1`, `voice_samples`, `style_directive`, and `recent_chapter_prose`. Do not stop to ask permission for routine drafting inside an authorized chapter range.
3. **Save with continuity package**. Call `authoring_save_scene_draft` (instead of standalone `save_scene_draft`) with `authorship: "assistant"`, the complete prose, and its structured continuity package (`character_states`, `canonical_facts`, `relationship_updates`, `beats`, `continuity_notes`, and `knowledge_learned` including any `secret_of_fact_id`). If the scene introduces no durable canon changes, include a `continuity_notes` entry stating that explicitly.
4. **Advance the run**. After `authoring_save_scene_draft` succeeds and any immediate style or consistency warnings are resolved, call `authoring_execute_next` to advance through post-save verification, commit, beat annotation, chapter summary, and checkpoint steps. Use `authoring_status` to inspect run phase, pending checkpoints, or blockers after a reconnect.
   - After findings, call `authoring_execute_next` to get the current `handoff_id`. Use `prepare_scene` with `intent=revise` at the supplied placement. Read `bible://{scene_id}` and match its `draft_source_revision` to the offer before editing `full_text`. The preparation excerpt may be incomplete. Preserve unaffected passages. For a host revision, address the reported findings and re-save with `authoring_save_scene_draft`. The save counts the revision attempt and queues verification. Use `_keep_existing_` only to keep the saved prose. For interrupted publication, retry with the original verified package only when Spindle requests it.

## 2. Post-Commit Canon Mining Handoff

When an authoring run enables `mining_policy: "propose_all"` (or when mining a committed scene manually):

1. Call `mine_scene_canon` to extract candidate canon deltas from the accepted scene prose without auto-mutating the Story Bible.
2. Inspect staged proposals with `list_canon_deltas` (`status: "staged"`) and adjudicate decided items with `decide_canon_deltas` using `action: "apply"` or `"reject"` (leave deferred proposals `staged` without submitting a decision, or hand off to the `canon-steward` workflow for full review).

## 3. Decoupled Autonomous Drafting (`draft_mode: "decoupled_prose"`)

When starting an autonomous agent run with `draft_mode: "decoupled_prose"`, Pass 1 drafts plain UTF-8 prose from a Director's Card on the `draft` route, and Pass 2 extracts continuity JSON across `["extract", "mine", "draft"]` failing closed by content rating (preserving Pass-1 prose across extraction retries).

<!-- tool: authoring_execute_next -->
<!-- tool: prepare_scene -->
<!-- tool: authoring_save_scene_draft -->
<!-- tool: authoring_status -->
<!-- tool: save_scene_draft -->
<!-- tool: decide_canon_deltas -->
<!-- tool: list_canon_deltas -->
<!-- tool: mine_scene_canon -->
