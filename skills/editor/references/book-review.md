# A first reading and an editorial pass

Use the release or full profile. Keep these passes separate. Agree on the book,
branch, intended audience and rating boundaries. Leave the manuscript alone.

## Give the reader only the story

Have a coordinator call `prepare_book_review` with `project_id`, `book_number`
and, when known, `branch_id`. The default is the session branch for this
project, then the project's active branch. Use the returned branch on later
calls and keep the `source_snapshot_hash`.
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

Switch to workflow-authoring or full for a revision. Keep the project,
branch and scene fixed. For human feedback, check the exact quote against
the current scene. Carry the author's requested change and what to protect
straight to the scene writer. No simulated reading is required.

For a simulated reading, load `authoring-supervisor`. Read the chapters
in order on the selected branch. A skipped run gives no reaction. Use an
eligible text-only HTTP route. Preview the editorial item. Match its scene
ID, prose digest and quote to the passage. Use only a reaction with
`reader_observation_current: true` for a passage revision.

When the author selects a simulated reaction, record the decision with the project
ID and `status: "accepted"`. From the same preview row, copy `item.id`
to `item_id`, `item.revision` to `expected_revision`, and `current_source_hash`
to `reviewed_source_hash`. If the row changed, read it again before deciding.
In `note`, say what to preserve, what to change and how to check the result.
An accepted chapter note applies within its own chapter. An accepted
reaction applies to the scene and passage revision it identifies.

Follow `scene-writer` with `intent: "revise"` on the same branch and scene.
Compare the candidate with the incumbent and check it against what the author
asked to preserve. Keep the current text if the evidence is incomplete, the
candidate fails or approval is missing. Read the full current scene and
check for omitted instructions. For an approved standalone edit use the
current preparation dependencies and expected scene version when committing.
In a supervised run, follow the supervisor's revision handoff and save path.

After a change, return to release or full to rescan. Reread the passage and
its consequences. For a human reading, compare the fresh reader's feedback
with the original brief.

Switch to workflow-authoring or full for a simulated reread. Start at the
earliest changed or unread chapter and read through the target. Check the
edit against the current reading before resolving the earlier item. A new
reaction requires a new author decision.
