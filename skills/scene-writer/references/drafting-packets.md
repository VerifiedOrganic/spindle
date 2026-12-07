# Drafting packet rollout

### Packet rollout boundary

`prepare_scene` now includes an assembled `drafting_packet_v1` payload alongside
the narrative scene context (and rating-cleared `recent_chapter_prose` plus voice
anchors), and autonomous authoring runs also support two-pass `decoupled_prose`
drafting (see `docs/authoring-supervisor.md`). Meanwhile, the typed
editorial controller (`critique_v1` / opt-in tokenizer-calibrated packet drafting)
remains opt-in; `EditorialPolicy::Legacy` is still the public default while
full release gates remain pending.

Future or opt-in packet prose tasks carry their own compact rubric; do not
append this skill, standards manuals, or tool instructions to a stateless
packet completion.

In opt-in tokenizer-calibrated packet drafting:

- A verified model tokenizer is required; unknown framing stops before dispatch.
- Plain-text artifacts preserve exact bytes and receipt provenance, and
  truncated drafts cannot be accepted.
- Accepted-text extraction failures keep prose staged for a retry without
  re-drafting; selected extraction canon uses preceding ratified evidence only.
- Operator calibration uses the standalone `spindle-tokenizer` CLI binary (not
  an MCP tool); optional final-message provider verification runs by default
  (see `docs/spindle-agent-config.md`). Never substitute an estimated token
  count or append skill content to the packet prompt.

<!-- tool: prepare_scene -->
