---
name: manuscript-importer
description: >
  Use when importing an existing manuscript, novel, or webnovel into Spindle to build a populated
  Story Bible and continue writing from the current ending. Covers the 8-pass reviewable import
  pipeline and local source-bridge synchronization.
---

# Manuscript Importer

Ingest an existing manuscript (`txt`, `md`, `html`, `epub`, or `docx`) through Spindle's reviewable, resumable import pipeline so continuation starts with a complete Story Bible.

## Source-Bridge File Synchronization

When imported chapters also live in local manuscript files:
1. Call `pull_chapter_from_file` when the local file has the latest edits.
2. Run import passes and review decisions.
3. Call `push_chapter_to_file` after accepted updates to write branch scenes back to disk and refresh `scene_source_link` offsets. If offsets drift after external edits, request operator repair rather than silently rewriting offsets.

## Reviewable Import Pipeline

After each pass, inspect progress with `import_status` (or `bible://projects/{project_id}/imports/{session_id}` and `/review-items`). A review item with status `open` is pending. Use `import_apply_review_decisions` with `applied`, `resolved`, or `skipped` for reviewed items. Include `correction` when a reviewed item needs a structured edit. Check `remaining_open_items` before hydrating.

Example arguments for `import_apply_review_decisions` with IDs from the import session:

```json
{
  "project_id": "project:example",
  "session_id": "import_session:example",
  "decisions": [
    {"review_item_id": "import_review_item:applied_example", "resolution": "applied"},
    {"review_item_id": "import_review_item:resolved_example", "resolution": "resolved"},
    {"review_item_id": "import_review_item:skipped_example", "resolution": "skipped"}
  ]
}
```

### Pass 0: Structural Ingestion (`import_manuscript`)
Call `import_manuscript` with `source_paths`, destination (`create_project_name` or `target_project_id`), optional `source_format_hint`, and `duplicate_strategy` (`reject` or `create_new_session`). Splits chapters and scenes, detects POV characters, and reports counts (`bible://projects/{project_id}/imports/{session_id}/structure`). Confirm chapter/scene splits with the author before extraction.

For structural corrections, keep `project_id` set to the session owner. Set `placement_target` to `{"hydrate_mode":"existing_project","target_project_id":"project:example"}` with optional `target_branch_id`, or to `{"hydrate_mode":"new_project"}`. Omit it to use the session default. Use the same mode and target IDs in `import_hydrate_bible` to recheck placement and create a fresh project when requested.

### Pass 1: Entity Extraction (`import_extract_entities`)
Call `import_extract_entities` (optional `segment_ids`, `limit`) to extract per-chapter characters, aliases, locations, key events, information exchanged, and relationship shifts. Present extracted entities to the author to catch missing characters or split aliases.

### Pass 2: Entity Consolidation (`import_consolidate_entities`)
Call `import_consolidate_entities` to deduplicate entities across chapters, merge aliases, track first/last appearances and scene counts, and rank characters by prominence.

### Pass 3: Deep Character Analysis (`import_analyze_character`)
Call `import_analyze_character` for batches of `cluster_ids` (top characters by prominence). Infers dialogue voice profiles (vocabulary, sentence structure, tics, formality, example lines), emotional profiles, decision patterns, state trajectories, and relationship trust/tension estimates. Review profiles with the author.

### Pass 4: World Extraction (`import_extract_world`)
Call `import_extract_world` to extract explicit and implicit world rules (costs, limits, side effects), locations, factions, and glossary terms. Confirm inferred rules with the author.

### Pass 5: Narrative Architecture (`import_analyze_narrative`)
Call `import_analyze_narrative` to identify active vs. resolved plot lines, unfulfilled narrative promises, character arc stages (Ghost/Wound/Lie/Want/Need/Truth), themes, and the opening reader contract. Ask the author where unresolved threads were headed.

### Pass 6: Final State Snapshot (`import_compute_final_state`)
Call `import_compute_final_state` to compute end-of-manuscript character locations, conditions, goals, knowledge boundaries, relationship levels, active thread tension, and world state. Resolve all remaining review items via `import_apply_review_decisions`.

### Pass 7: Bible Hydration (`import_hydrate_bible`)
Call `import_hydrate_bible` with `project_id`, `session_id`, and the required `include_scenes` boolean. Use `hydrate_mode: "existing_project"` with the destination project and, if needed, branch IDs. To create a destination during hydration, use `hydrate_mode: "new_project"` with `create_project_name`. Hydration materializes books, chapters, scenes, entities, voice profiles, arcs, promises, relationships, and final snapshots (`bible://projects/{project_id}/imports/{session_id}/hydration-report`).

Give a hydration operation a session-scoped `operation_key` and retry with that key and the same options to reuse its destination. Use a fresh key for a deliberate clone in `new_project` mode. A new-project request without a key can create another project when retried after a lost response. To add sections to an allocated destination, make a separate `existing_project` request with its reported project and branch IDs. Use a fresh key if you key that request.

Example arguments for `import_hydrate_bible` to hydrate an existing branch:

```json
{
  "project_id": "project:example",
  "session_id": "import_session:example",
  "target_project_id": "project:example",
  "target_branch_id": "bible_branch:example",
  "hydrate_mode": "existing_project",
  "include_scenes": true
}
```

Example arguments for `import_hydrate_bible` to create a destination:

```json
{
  "project_id": "project:example",
  "session_id": "import_session:example",
  "create_project_name": "The Harbor Map",
  "hydrate_mode": "new_project",
  "operation_key": "harbor-map-destination",
  "include_scenes": false
}
```

## Post-Import Continuation and Targeted Fixes

After hydration, hand off to `scene-writer` to draft the next chapter. For targeted canon additions without re-running the import pipeline, use `record_knowledge` (`character_id`, `fact`, `source_summary`, `reader_visible`, optional `learned_at`) for character knowledge and `register_canonical_fact` for world/character canon facts.

<!-- tool: import_analyze_character -->
<!-- tool: import_analyze_narrative -->
<!-- tool: import_apply_review_decisions -->
<!-- tool: import_compute_final_state -->
<!-- tool: import_consolidate_entities -->
<!-- tool: import_extract_entities -->
<!-- tool: import_extract_world -->
<!-- tool: import_hydrate_bible -->
<!-- tool: import_manuscript -->
<!-- tool: import_status -->
<!-- tool: pull_chapter_from_file -->
<!-- tool: push_chapter_to_file -->
<!-- tool: record_knowledge -->
<!-- tool: register_canonical_fact -->
