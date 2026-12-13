# A first reading and an editorial pass

Use the release or full profile. Keep these passes separate. Agree on the book,
branch, intended audience and rating boundaries. Leave the manuscript alone.

## Give the reader only the story

Have a coordinator call `prepare_book_review` with `project_id`, `book_number`
and, when known, `branch_id`. Keep the returned branch and `source_snapshot_hash`.
Pass each `next_continuation` intact as `continuation` until it is absent.
Resolve readable scene IDs as `bible://{scene_id}` in chapter and scene order.
Check each text against `text_sha256`. On a mismatch, branch change or stale
page, start a new scan. Record missing, empty, excluded or unreadable scenes.

For a cold read give a separate reader **only** the audience and permitted prose
through the current chapter. Withhold summaries, findings, explanations and later
chapters. If the editor has already seen those, label their own reading informed.
At each break, before showing the next chapter, ask whether they would continue,
pause or stop and where their attention first shifted. Capture the exact words
or a scene location. What question are they eager to answer? What, if anything,
could they no longer follow? Allow “none” and “unsure”.

## Test the book's effect against the text

After the read, compare reactions with the scan. Check the actual prose around
each lead. A structural scan alone counts as zero new readings. Excerpts, model
reads and human reactions are different evidence. State who read which scenes,
the gaps and the version. Limit conclusions accordingly.

- Follow one consequential choice from the opening through a midpoint setback
  to the ending. What did it cost, and how did it change a relationship?
- Find the moment a promise became believable and where it paid off, changed
  meaning or was deliberately left open. A date alone cannot prove a payoff.
- Quote two speakers under pressure. Listen for different rhythms, motives
  and what each leaves unsaid. Try a reading where repetition is a refrain.
- Revisit the first attention slip. What did the reader expect to change?
  Check whether quiet gave the previous turn room to land. Read the ending
  against the opening promise, including what the final image leaves behind.

Return the strongest passage to protect and up to three priorities. For each,
give a location, short quote, likely effect, strongest counterreading, smallest
useful experiment and what to ask on a reread. Mark uncertainty. Recommend no
change when the evidence is weak. Let the author select any revision. After a
change, rescan and reread the affected passages and their consequences.

<!-- tool: prepare_book_review -->

## Carry a selected change into revision

Use the workflow-authoring or full profile for the reader and decision tools.
For a simulated read, call `read_episode` on the chosen project and branch
through the affected chapter in order. Review `get_editorial_queue`, then
request the item as `preview_item_id`. Match the item's scene ID, prose digest
and quote to the passage. Treat reactions as advisory and use only one with
`reader_observation_current: true` for a passage revision.

When the author selects an experiment, call `decide_editorial_item` with the
item ID, current `expected_revision`, the queue's `current_source_hash` as
`reviewed_source_hash`, and `status: "accepted"`. Record what to preserve,
what should change and the success check in the note. An accepted chapter
note applies within its own chapter. An accepted reaction applies to the
scene and passage revision it identifies.

Use `prepare_scene` with `intent: "revise"` on the same branch and scene.
Compare the candidate with the incumbent and check it against what the author
asked to preserve. Keep the current text if the evidence is incomplete, the
candidate fails or approval is missing. When the author approves the change,
send the current preparation dependencies and expected scene version to
`commit_scene`.

After a change, rescan and reread the passage and its consequences. Start
the simulated reread at the earliest changed or unread chapter, then reread
through the target. Use the current reading to check the edit before marking
the earlier item resolved. A new reaction requires a new author decision.
