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
