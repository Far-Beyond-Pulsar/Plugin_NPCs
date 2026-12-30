# Plugin_NPCs

`pulsar.npcs`: navmeshes and paths, behavior trees, tasks and senses. Pulsar-Native vendors this repository at
`plugins/vendor/npcs`; it builds only inside a Pulsar-Native checkout (see `README.md`).

Read Pulsar-Native's `.agents/NPCS_PLAN.md` first: the design, what is built (section 11) and what is not.
`AGENTS.md`, `.agents/PLUGIN_SYSTEM.md` and `.agents/CRATES.md` there cover plugins in general.

- `npcs_nav` and `npcs_behavior` depend on no engine crate, so their tests take seconds. Keep decisions there.
- Ground that changes comes from `pulsar_solids` (`component/src/ground.rs`). Name no kind of ground. A game reads
  colliders once and follows only the ground, and in a level that streams the colliders that come in as well
  (open space follows those that come and go in any level);
  `build::play` is its entry, in the plugin's tick.
- A property that names a file ends in `_asset`: packaging follows properties by that name.
- Task graphs go through `blueprint_api` (`pulsar.blueprints.api`), never the Blueprint plugin's root crate.
- A change to how anything is drawn loads Helio's `helio-architecture` skill first
  (`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`).
