# NPCs

Characters that act on their own: navmeshes and paths, behavior trees, tasks and senses.

## Getting started

1. Open your project in the Pulsar editor.
2. In the level editor's Create menu, add **NPC guard** (patrols and chases the player) or **NPC** (strolls about).
3. The first one brings a navmesh, which fits the level by itself. Play the level.
4. Press F9 while playing to see each NPC's way, senses and behavior.

## What you need

- [Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native). The plugin comes with its source (`plugins/vendor/npcs`), so there is nothing else to download. It is on by default. To turn it off for a project, add `"pulsar.npcs" = false` under `[plugins]` in the project's `Pulsar.toml`.
- Ground with physics colliders (the physics plugin) for a navmesh to stand on.
- For the example person that the Create menu entries use, the animation and meshes plugins.

![The behavior editor with a guard's behavior open: fight a target, look into a noise, patrol, wait](docs/behavior-editor.png)

A task is a graph inside the behavior, with parameters each card fills in:

![The Swing Baton task: a Task Input node with a Damage parameter, a wait, and Finish Task](docs/task-graph.png)

*Watch* shows what an NPC does while the level plays or the game runs from Build & Run, and why:

![The guard's behavior with its Wait card lit. Below: Fight needs Target is set, Look into it needs Noise is set, Patrol could not run](docs/watching.png)

## What it adds

- **A guard in a minute**: *NPC guard* in the level editor's Create menu is a person who patrols and chases the
  player when they see them. *NPC* strolls about. Both walk with the animation plugin's example person; give the *Body* another
  skeletal mesh and animation graph to change that. The first brings the navmesh, which fits the level by itself.
- **Ready-made behaviors**: `Wander`, `Patrol`, `Guard`, `Chase`, `Flee` and `ArmedGuard`, in `plugins/NPCs/behaviors/`. Use one as it is, or
  copy it into the project and change it.
- **An example level** of an NPC that plans, `examples/armed_guard`: a guard with no weapon fetches one, then attacks.
- **An example level** of a Task Network, `examples/locked_armoury`: the weapon is behind a locked door, and the guard
  runs out of ammunition.
- **Watching**: F9 while playing draws, over the nearest NPCs, the way each goes, what it sees and hears, and which part of its
  behavior runs. The editor shows the same for what is selected. Build & Run has it too; the game players get does not.
- **Watching one think**: *Watch* in the behavior editor lights up the cards one NPC runs, in a level that plays or in a
  game that Build & Run started, with what it remembers, its last decisions and why nothing that comes first in the tree runs.
- **Bodies and ground**: a `.navtypes` file says who walks (a person, a troll) and what a metre of mud or road costs. It has an
  editor; *Bodies and ground* in the Navigation panel opens it.

  ![Two bodies, a person and a troll, drawn with the step and slope they can take, and two grounds with their costs](docs/bodies-and-ground.png)

- **An assistant's hands**: the AI assistant, or a client of the editor's MCP server, reads and writes behaviors, asks an NPC
  what it does and why, and tests a path.
- **Behaviors** (`.behavior`): a tree of what an NPC does, read from the top and arranged by the editor. Conditions sit
  on the cards, and an NPC's memory is part of the file.
- **Good spots**: *Wander*, *Take Cover*, *Get Away* and *Get A View* choose a place that can be reached and go there.
- **Groups**: one NPC becomes twenty when the game begins, each with a place of its own.
- **Tasks**: a behavior's own tasks are Blueprint graphs inside it. A Task Input node gives a graph its parameters, and
  every card that uses the task fills them in.
- **Navmesh**: built from a level's colliders and from ground that can be dug, such as voxel terrain, and kept up to
  date in the editor as they change. The level editor's Navigation mode shows it, tests paths, blocks areas and links
  gaps.
- **Living ground**: while playing, the tiles over ground that is dug or built on are built again off the frame, and
  NPCs on their way find another one. It works on whatever answers the engine's `pulsar_solids`.
- **Planets**: whatever pulls toward its middle is walked on all the way round. A navmesh that fits its level needs nothing
  set: ground is built around the people on a planet and along their ways, and goes along when the planet moves and turns.
- **Long routes**: an NPC is sent across the whole level like across a room. A kilometre is planned in about half a
  millisecond, a goal nobody can reach is known before it is looked for, and NPCs who go to one place share the way.
- **Water**: an NPC on foot walks into a lake, swims where it cannot stand and walks out on the other side, by itself,
  in whatever answers the engine's `pulsar_liquids`. It goes round when that is not much further, and what a metre of
  deep water costs is set with the grounds. Ten thousand swim for about what they cost on land.
- **Flying and swimming**: an NPC whose *Movement* is Flying or Swimming goes over and round what is in its way, with no
  navmesh, on planets too, and one that swims stays under water. A thousand take about 3 ms of a frame.
- **Driving**: an NPC on a vehicle drives it instead of walking, with the same behaviors (`docs/movement.md`).
- **Crowds**: thousands walk at once and keep out of each other's way. Corridors and doors full of people clear, steered by
  a small network trained for it; nothing has to be set up.
- **Senses**: sight, hearing and damage taken, by team, which can fill an NPC's memory. Walls and hills hide what is behind
  them until they are dug away. A noise is heard as the player would hear it: by the open door, hardly through the shut
  one, through a curtain and not through concrete, and out of a portal. The steps of other teams, what falls or is run into,
  and alarms are heard by themselves: `Noise Reach` on the Footstep, Impact Sound and Audio Source components says how
  far (`Make Noise` is for all else). Players are noticed without setting anything up. In a multiplayer game players
  see every NPC near them, a group's too, without setting anything up. In a world on several servers each NPC thinks
  on the one whose ground it is on, and keeps its round when it walks to the next. Thousands look and listen for a millisecond or two a frame.
- **One number for what they cost**: *Project Settings > NPCs > Time for NPCs* is the most milliseconds of a frame they
  take. With more to do than fits, those far from every player look around less often first, and walk on meanwhile.

| Component | What |
|---|---|
| `AiControllerComponent` | Runs a behavior on its object |
| `NavAgentComponent` | Walks its object along the navmesh, or flies or swims it. Works without a behavior |
| `SensesComponent` | Sees, hears and notices damage |
| `NoticeableComponent` | Can be seen and heard, and is on a side |
| `PatrolRouteComponent` | The points of a patrol |
| `NpcGroupComponent` | Makes its NPC a group when the game begins |
| `NavmeshComponent` | Makes the level walkable, or a box of it |
| `NavAreaComponent` | Blocks part of the navmesh, or says what kind of ground it is |
| `NavLinkComponent` | A way across a gap: a jump, a ladder, a door. It can play a montage, take a set time, and be shut until opened (`Open Link`; `waiting` says who is there) |

## For developers

Pulsar-Native vendors this repository as a git submodule at `plugins/vendor/npcs`. It builds only inside a Pulsar-Native checkout. The design, and what is built of it, is in `.agents/NPCS_PLAN.md`.

### Crates

| Crate | Path | What |
|---|---|---|
| `npcs_nav` | `nav/` | Walkable tiles built from solid geometry, paths across them and through open space, the `.navmesh` file. No engine crate |
| `npcs_behavior` | `behavior/` | The `.behavior` file, what a tree decides, and its task graphs |
| `npcs_api` | `api/` | The contract a plugin implements to move NPCs that do not walk (a vehicle) |
| `npcs_component` | `component/` | The components, movement, senses, running behaviors, and the navmesh builder |
| `npcs_editor` | `editor/` | The behavior editor and the level editor's Navigation mode |
| `npcs_plugin` | `.` | The root crate: every registration (`editor` feature for the editor's) |
| `npcs-examples` | `examples/` | The behavior editor in a window of its own |

### Building and testing

The crates are members of Pulsar-Native's workspace and build only inside a checkout of it:

```bash
git clone --recursive https://github.com/Far-Beyond-Pulsar/Pulsar-Native
cd Pulsar-Native
cargo test -p npcs_nav -p npcs_behavior --features npcs_behavior/compile
cargo bench -p npcs_nav --bench routes --bench crowds --bench sight
cargo test -p npcs_plugin -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu --test ground --test crowd --test senses --test spots --test drive
cargo test --release -p installed_plugins --test npcs --test npcs_behaviors --test npcs_package --test npcs_presets --test npcs_voxel
```

The network that steers in a crowd (`nav/steer.net`) is trained by `nav/training/steer.py`, which says how.

The behavior editor on its own, on `examples/guard.behavior` or a file you name:

```bash
cargo build --release -p npcs-examples -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu
cargo run --release -p npcs-examples --bin behavior_editor_standalone
```

## License

See [LICENSE](LICENSE).
