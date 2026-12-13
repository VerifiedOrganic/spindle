[Spindle](../README.md) › [Docs](README.md) › Whole-book review

# Review a complete draft

Start with the question the book asks of its reader. In a mystery, when did a
detail turn into a clue? In a family story, when did one person finally stop
speaking for another? Decide who will read and what material they can see.
Then collect a first impression before showing anyone the author's plan.

The editor can use `prepare_book_review` on the [release or full
profile](tool-profiles.md). It returns a read-only map of one book. It
doesn't call a model, change a draft, approve a revision or block an export.

## Ask the editor

> Review book 1 on my active branch. Give a fresh reader only the manuscript,
> one chapter at a time. Keep a record of any gaps. Collect their reactions
> before showing them my plans. Afterwards, show me one passage to protect
> and at most three changes worth trying. Wait for my choice before editing.

If there is no separate reader, ask for an informed editorial read. Say which
passages you read and which you only sampled. A structural scan on its own
adds zero readings.

## Get the map

Load `get_skill(name="editor")` and `get_reference(name="editor/book-review")`.
Use `set_active_project` to select the project. For the first page call
`prepare_book_review` with the real project ID and a one-based book number.

```json
{"project_id": "project:example", "book_number": 1, "page_size": 12}
```

An explicit `branch_id` takes priority. Without one, Spindle uses the branch
selected in this session for that project, then the project's active branch.
Use the **returned branch** for every later request. Keep the
`source_snapshot_hash` and send the exact `next_continuation` back as
`continuation`. The values below illustrate the shape.

```json
{
  "project_id": "project:example",
  "book_number": 1,
  "branch_id": "bible_branch:example",
  "continuation": {"source_snapshot_hash": "copy-the-returned-hash", "offset": 12}
}
```

Keep going until `next_continuation` is absent. The page size can be 1–24
entries and defaults to 12. A byte budget can shorten a page. Entries may
split a chapter across pages. The `coverage` totals describe the whole
snapshot and repeat on each page. Do not sum them. If a continuation is
stale, start again without a continuation and discard the old page set.

The `spindle.book_review.v1` response includes `limitations` and `entries`.
The `kind` field tells you how to use each entry.

| Entry | What to check |
| --- | --- |
| `chapter` | Check prose availability, saved summary and reading state separately. Summaries can be missing, stale or unverified. A saved summary cannot stand in for prose. |
| `scene` | Check chapter and scene order, `planned`, `scene_id`, `content_rating` and `text_sha256`. Look for a missing slot, an empty scene or a nonempty stub marked unreadable. |
| `pacing_point` | Compare the mean intensity of annotated readable scenes with the passages themselves. Sparse annotation and an intentional pause can explain a dip. |
| `promise` | Check the planting, planned payoff and status history. Find the passage that actually delivers or deliberately defers it. Keep an unresolved ending open when that serves the book. |
| `finding` | Inspect the `advisory_kind`, description and evidence. When `evidence_total` exceeds the returned locations, seek the other occurrences before generalizing. |

`coverage.status` can be `empty`, `no_readable_prose` or `structural_scan`.
Inspect the chapter and scene entries even when the scan finds some readable
prose. `model_read` describes saved simulated reading evidence for this
revision. `unknown` means coverage could not be established, `unreviewed`
means there is no recorded read and `unavailable` means there is no readable
scene for the chapter. None of these is a human judgment or approval.

## Read without spoilers

Keep the map with the coordinator. Fetch each readable scene through
`bible://{scene_id}`, for example `bible://scene:example`. Order the scenes by
chapter number and scene order. Compare the SHA-256 of the exact UTF-8
`full_text` with `text_sha256`. Preserve line breaks. Evidence offsets, when
present, count UTF-8 bytes from the start of that scene, with the end excluded.
If the text has changed, rescan. A short excerpt is a locator.

Give a fresh reader the intended audience and only the permitted prose
through the current chapter. Keep the scan, character notes, later events,
summaries and outline out of that conversation. Record any skipped or
inaccessible text. Do not fill gaps from plans.

At each chapter break, before revealing the next chapter, ask the reader these questions.

- Would you continue, pause or stop here? Where did your attention first
  change? A quote or a chapter and scene gives us a place to look.
- What are you eager to find out? What could you no longer follow?
- Whose choice changed your expectations, if anyone's?

Allow uncertainty and no change in attention. After the ending ask which
earlier moment now means something different and which promise, if any,
still feels unpaid. Keep first impressions intact when you compare them
with the plan.

### Use a simulated reader

On the workflow-authoring or full profile, `read_episode` follows the same
branch selection as the map and editorial queue. Pass the returned branch
explicitly when switching profiles or starting another session. Write
`reader_contract.promise` as a spoiler-free pitch. The reader can see it.
Put private craft directions and boundaries in their own fields. Spindle
selects reading questions using the pitch, genre and project type.

Configure a [text-only HTTP reader](spindle-agent-config.md#reader-simulation)
with clearance for the material. An ineligible route can leave a reading
skipped. Check the reported status, unread chapters and gaps before using a
reaction. A `model_read` records model feedback for the reviewed text.
It tells you nothing about a human reader's preference.

Check the stated choice alongside engagement. A reader can stay attentive
and still decide to stop. When available, Series shows the choice and
reason. In a supervised run, the checkpoint report records `decision` and
`decision_reason` in each affected chapter under `reader_sim.chapters`.
The compact `authoring_status` summary keeps the choice and omits the
reason. Check `reading_status` in each checkpoint's `reader_sim_engagement`
list. A `partial` reading has gaps in that chapter. A `read` can still have
unread earlier chapters. An absent field leaves coverage unknown.
These reactions are advisory. A stop does not pause the run.

Keep the original feedback you want to compare. A fresh reading replaces
the cached result and can invalidate later chapters. Saved checkpoint
reports and editorial decisions keep their history. Reread in order from
the first changed or missing chapter.

## Choose an edit

Follow one character's important decision from its first setup, through
a costly choice, to the last scene. Compare what the character wanted,
what they withheld in dialogue and how another person responded. Read two
speakers aloud. Listen for whether cadence or word choice distinguishes them
without a dialogue tag. Compare the opening with the last image.

For each priority give the passage, effect on the reader, strongest alternative
interpretation, what to protect, one small experiment and a question for a
reread. An example from an imagined ferry story might read like this.

> **Chapter 4, scene 2.** At “She checked the timetable again,” I was still
> waiting to learn what the missed ferry cost her. The repetition may be her
> way of avoiding a call. Keep the timetable motif. Try moving her brother's
> unanswered message ahead of the second check. On rereading, can the reader
> tell what she fears without losing the silence between them?

An editor can recommend keeping a passage intact. A recommendation stays open
until the author chooses an experiment and authorizes the revision.

**For a human reading**, keep the exact quote, scene, version and reaction
with the author's requested change and what must survive the edit. Check
the quote against the current scene. With the author's approval, you can
log the handoff using `record_note` with `project_id`, `branch_id` and
`note`. Carry the brief into the revision yourself. The note records
session activity. Proceed to step 3 for a standalone edit, then give the
revised passage to a fresh reader. No simulated reading or queue item is
required.

**For a simulated reading**, start with step 1.

1. **Select the passage.** On the workflow-authoring or full profile, use
   `read_episode` in chapter order for a simulated reread. Inspect
   `get_editorial_queue` on that project and branch. A passage reaction carries
   a scene ID, prose digest and byte range from its reading. Request
   `preview_item_id` to see the current chapter and the supporting quote.
   Use reactions marked `reader_observation_current: true`.
2. **Record the author's intent.** When the author selects a reaction, call
   `decide_editorial_item` with the project ID and `status: "accepted"`. From
   the same reviewed row, copy `item.id` to `item_id`, `item.revision` to
   `expected_revision` and `current_source_hash` to `reviewed_source_hash`.
   If the row changed, read the new preview before deciding. In `note`, say
   what to preserve, what to change and how to check the result.
   The selected reaction reaches the affected scene. An accepted chapter
   concern contributes the author's note within that chapter.
3. **Prepare and check the edit.** Use `workflow-authoring` or `full`.
   If you're still in `release`, [switch profiles](tool-profiles.md)
   with `use_profile`. Confirm the project and branch before you edit.
   Call `prepare_scene` with `intent: "revise"` and the selected scene
   and branch. Compare the proposed prose with the
   incumbent for the protected elements and run the applicable consistency
   checks. Retain the incumbent if the evidence or approval is missing, or
   the candidate fails. Check for omitted notes or truncated prose. Read
   the complete current scene before rewriting it.
   - For a standalone edit, pass the current preparation dependencies and
     expected scene version to `commit_scene` after approval. If the basis
     changed, prepare again and reassess the candidate.
   - During a [supervised run](authoring-supervisor.md), follow
     `authoring_execute_next`. For a host revision, match the scene
     resource's `draft_source_revision` to the offer. Edit its `full_text`
     and use the current `handoff_id` with `authoring_save_scene_draft`.
     This lets the run track the attempt and verify it.
4. **Reread the result.** Use `release` or `full` for a fresh map. Reread
   the passage, its setup and its consequences. For a simulated reread,
   use `workflow-authoring` or `full` again. Rebuild the reader's memory
   from the earliest changed or unread chapter through the passage.
   Compare the new reaction with the old one before resolving the item.
   Any new reaction has its own selection and decision history.
