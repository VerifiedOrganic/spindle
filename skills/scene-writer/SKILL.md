---
name: scene-writer
description: >
  Core fiction scene-writing workflow. Use whenever drafting, continuing, or revising a scene or
  chapter. Covers context preparation, authoring provenance, voice/canon constraints, focused
  self-review, validation, state commit, recovery, and honest completion.
---

# Scene Writer

Follow the project’s **Project Style Requirements** (`promise`, `style_notes`, `boundaries`, `style` rules and `narrator_voice`). These outrank generic craft advice.

## Voice and Delivery

Follow the author’s direction. Flag canon or boundary conflicts. In standalone work, draft, save and fix routine issues directly.

Read `novel.recent_chapter_prose`, `voice_samples` and character profiles. Use `save_voice_anchor` and `list_voice_anchors` for models and counterexamples. Match cadence and distance without copying.

Save only manuscript prose. Include headings only when the book calls for them. Check prose and state updates in tool results.

## Step 1: Prepare Context

A scene manifest replaces the four setup steps below. Use the supplied context. If the manifest includes `prepare_scene_request`, call only `prepare_scene` with that exact request including `approved_context`. On refusal or mismatch return `{"error":"approved scene context is unavailable"}`. Never retry unguarded. Return the requested draft to the host and leave all saves to it.

1. Set the project and branch with `set_active_project` once per session.
2. Call `prepare_scene` with `intent` (`draft`, `revise`, `continue`), scene or placement, cast and `budget_tokens`. Check `scene_purpose`, `hard_constraints`, `existing_prose`, `drafting_packet_v1` and `coverage`.
3. For details, use `get_writer_state`, `get_chapter_briefing`, `get_scene_context`, `get_character_snapshot`, `find_scenes_referencing`, `list_chapter_scenes`, or `list_book_chapters`.
4. Before offloading to a server-side route, check `bible://config/routing` (`caller_should_send_brief`, `adapter_kind`) and load `get_reference(name="scene-writer/offloaded-generation")`.

## Step 2: Enforce Canon, Voice, and Constraints

- **Project Style Requirements (`novel.style_directive`)**: Obey `reader_contract.promise`, `style_notes`, `boundaries`, `[STYLE DIRECTIVE]` world rules, and `narrator_voice` (`emotional_register`, `pacing_feel`, `comedy_density`, `interiority_ratio`, `chapter_ending_style`).
- **Pacing and agency**. Use `novel.pacing_directives` to revisit `behind` or `stalled` arcs and give `ahead` or `in_cooldown` arcs room. Let `scene.agency_check` prompt a look at choices, refusals or delays. Respect deliberate stillness.
- **World Rules & Promises (`novel.world_rules`, `novel.narrative_promises_due`, `novel.semantic_references`)**: Never violate world rules or invent unseeded capabilities; pay off due promises when earned.
- **Knowledge & `[SECRETS IN PLAY]` (`novel.knowledge_briefing`)**: Characters act only on what they know at this cursor. Under `[SECRETS IN PLAY]`, characters in `Present and NOT in the know` must never reference, imply, or react to the secret; under a POV-only secret, narration may hold private awareness while dialogue and outward behavior stay sealed. For an on-page reveal, set `secret_of_fact_id` on `record_knowledge` with `learned_at` so the circle expands forward without leaking backward.

## Step 3: Plan Beats and Draft Prose

Set the POV goal and what changes. Outline beats (`goal`, `conflict`, `disaster`, `reaction`, `dilemma`, `decision`, `revelation`, `reversal`, `escalation`, `calm`, `transition`) with `plan_chapter` or `annotate_scene_beats`.

Follow `scene_purpose.expected_beats` and `planned_purpose`. Honor the approved close in the last planned scene, including quiet or open endings.

Let each speaker’s goals, entry state, emotions, voice and relationships shape what they say, withhold or risk under pressure. Use examples for cadence. Keep a named POV even if details are missing.

Write with clear stimulus-response causality, concrete character-specific details, distinct dialogue voices, and strict POV filtering. Ground every in-scene time jump in place, body, and mundane action (`[IN-WORLD TIME]`).

## Step 4: Content Rating and Provenance

Choose `general`, `teen`, `mature`, or `explicit` deliberately and verify boundaries against the reader contract.

- Pass `authorship: "assistant"` to `commit_scene` for host-composed or host-revised prose (`"human"` is reserved for the author's own writing), and the server `generation_receipt` when one is required.
- **Explicit sexual prose origin gate**: `commit_scene` rejects client-authored explicit sexual prose without a server-side generation receipt. When drafting or revising `explicit` sexual prose, load `get_reference(name="scene-writer/offloaded-generation")`.

## Step 5: Self-Review and Preflight

Preflight with `commit_scene` (`dry_run: true`) using the payload you intend to commit, and inspect `issues`, `warnings`, `blocking_count`, and `coverage`; a blocking finding writes nothing. Review the prose against the checks below, then revise. `save_scene_draft` remains save-only compatibility: it applies no continuity, beats, summary, or cursor.

1. **Findings**: Check world-rule, canonical-fact, retcon-reachability, style-contract, and advisory temporal findings from the preflight.
2. **Step 5a — Genre & Style Gate**: Verify tone match, `narrator_voice` delivery, genre payload density, active co-leads, `chapter_ending_style`, and cadence. Rewrite and re-save if any check fails.
3. **Step 5b — Fiction Anti-Slop & Craft Gate**: Check `anti_slop` against `compact_shelf_digest`, `voice_samples`, and `scene_negatives` (full 12-shelf catalog at `bible://references/anti-slop`):
   - **Hard shelves**: `contrast_not_x_but_y` (<=1/chapter), `emotion_cocktail` (0), `fishing_ending` (0).
   - **Soft shelves** (advisory; `said_bookism` is soft-only by default at <=2 non-`said` tags/chapter): `said_bookism`, `body_reactions`, `eye_department`, `gesture_rack`, `atmosphere_prefabs`, `naming_watchlist`, `rhythm_cadence`, `triadic_listing`, `solitary_fade`.
   - When a shelf hits, rewrite from the scene beat in 1–2 passes (never synonym-swap) and re-save.
4. **Consistency & Review**: Run `check_consistency` (canon, rules, voice, retcons, style, chronology, knowledge; with `deep_check: true`, inspect `audit_coverage` and `next_offset`). Use `run_dual_persona_review` for Craft, Critic, and Reader review.

## Step 6: Commit the Scene Atomically

Call `commit_scene` once with exactly one of `full_text` or `prose_path`, plus `summary`, `content_rating`, `authorship`, the preparation token and `expected_scene_version`, the typed `continuity` package, `beat_annotations`, an optional chapter-final `chapter_summary`, and a client `idempotency_key`. It applies prose, approved continuity, beats, summary, and cursor in one write.

In `chapter_summary.arc_advances`, list each approved `character_arc_id` as a separate string. Notes and proposals stay advisory. A manual summary replaces the list. After a rewrite, check `pacing_warnings` and reconfirm only advances the new prose supports.

Long scenes: use workspace `prose_path` (exactly one; primary-resolved) not `full_text`; continuity follow-ups.

1. **Inspect the receipt**: Check `issues`, `warnings`, `blocking_count`, `coverage`, `applied`, `beat_count`, `chapter_summary_saved`, `writer_cursor`, `follow_ups`, and `undo_support`. Retry only with the same key and payload; a different payload fails.
2. **Targeted repair**: Outside the ordinary loop, `set_scene_clock`, `commit_character_state`, `update_relationship`, `record_knowledge` (or `create_future_knowledge`), `update_promise_status`, `update_entity`, `update_world_rule`, `annotate_scene_beats`, `commit_scene_changes`, `save_summary`, and `update_writer_position` remain available.
3. **Author decisions only**: Mined canon proposals never auto-ratify; use the ratification workflow in `scene-writer/authoring-runs`. After a timeout or reconnect, inspect `get_writer_state` before retrying.

## On-Demand References (Load Only When Triggered)

Never read every reference before drafting; call `get_reference` only when needed:

- `scene-writer/offloaded-generation`: Explicit-rating offload, `generation_id` receipts, and `bible://config/routing` (`caller_should_send_brief` / `adapter_kind`).
- `scene-writer/craft-and-voice`: Swain's Scene/Sequel framework, MRU/dialogue/POV craft, and common failure modes.
- `scene-writer/research-and-sources`: Scene research packs, read-only canon recon subagents, and local file sync.
- `scene-writer/authoring-runs`: Supervised authoring run drafting and post-commit canon mining.
- `scene-writer/drafting-packets`: Typed drafting-packet rollout boundary.
- `anti-slop`: Full 12-shelf fiction anti-slop catalog.

<!-- tool: annotate_scene_beats -->
<!-- tool: check_consistency -->
<!-- tool: commit_character_state -->
<!-- tool: commit_scene -->
<!-- tool: commit_scene_changes -->
<!-- tool: create_character -->
<!-- tool: create_future_knowledge -->
<!-- tool: create_world_rule -->
<!-- tool: find_scenes_referencing -->
<!-- tool: get_chapter_briefing -->
<!-- tool: get_character_snapshot -->
<!-- tool: get_entity -->
<!-- tool: get_reference -->
<!-- tool: get_scene_context -->
<!-- tool: get_writer_state -->
<!-- tool: list_book_chapters -->
<!-- tool: list_chapter_scenes -->
<!-- tool: list_voice_anchors -->
<!-- tool: plan_chapter -->
<!-- tool: prepare_scene -->
<!-- tool: record_knowledge -->
<!-- tool: record_note -->
<!-- tool: register_canonical_fact -->
<!-- tool: run_dual_persona_review -->
<!-- tool: save_scene_draft -->
<!-- tool: save_summary -->
<!-- tool: save_voice_anchor -->
<!-- tool: set_active_project -->
<!-- tool: set_scene_clock -->
<!-- tool: update_entity -->
<!-- tool: update_promise_status -->
<!-- tool: update_relationship -->
<!-- tool: update_world_rule -->
<!-- tool: update_writer_position -->
