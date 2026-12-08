[Spindle](../../README.md) › [Docs](../README.md) › Spindle skills

# Spindle skills

The skill prompts live in the root [`skills/`](../../skills) folder, not here.
That folder is the source of truth: the `spindle-skills` crate embeds it at
build time, and the server serves each skill as a `bible://skills/{skill-name}`
resource. Clients without resource support get the same content through the
`list_skills`, `get_skill`, and `get_reference` tools.

Don't keep copies of skill prompts under `docs/`. Edit
`skills/<skill-name>/SKILL.md`, then run the checks in
[CONTRIBUTING.md](../../CONTRIBUTING.md#run-the-checks). A skill change also
changes manifests and snapshots; see [Skill manifests](../skill-manifests.md).
