# Movement other than walking

For [issue #33](https://github.com/Far-Beyond-Pulsar/Plugin_NPCs/issues/33).
NPCs walk a navmesh with links, fly, swim, and drive vehicles.

## One behavior for all

A behavior never says how an NPC moves. **Move To**, **Follow** and **Patrol**
ask the agent to go to a goal, and read back the same `Idle`, `Moving`,
`Arrived` and `Failed`, with the same two events. That is the whole seam: an
NPC's body says how it moves, not its behavior. So a behavior written for a
guard on foot runs unchanged on a driver.

## Walking into water

An NPC on foot swims where the water is too deep to stand in, and walks out
again. It is still *Walking*: deep water is part of its navmesh, as far under
the surface as a swimmer's feet are (`nav/src/water.rs`,
`component/src/waters.rs`). A body type says whether it swims, stays out or
walks on along the bed. Give a vehicle one that stays out.

## When colliders change

The walking navmesh is built again only for the tiles that a changed collider
reaches. In the editor that is every collider. A game that plays a level which is
all there does not follow colliders for walking: one that moves, comes or goes is
not in the way of the walking navmesh, or stays in it. Ground that is dug or
built on is followed, and so is a `NavAreaComponent`, which goes with its
object: put one on a door or a crate that moves. A level that streams follows the
colliders that stream in. Those who fly or swim follow every collider.

## Flying and swimming

**Movement** on the Nav Agent is *Walking*, *Flying* or *Swimming*. This plugin
moves all three. Those who fly or swim need no navmesh: they go through open
space, which a game builds around them from the same colliders and ground
(`nav/src/open/`, `component/src/open/`, `component/src/agent/afloat.rs`).
The engine's page on NPCs has the design, the measurements and the limits.

## Where the level has streamed out

A cell that leaves the world changes no walking tile. An NPC that walks into a
part of the level that has streamed out goes on over the navmesh as it was, at
the full rate or the reduced one of those far from every player, and nothing
holds it there: what was taken out or changed meanwhile is not in its way, and a
character body there has no floor of colliders. Ground that was never there while
the game ran, and has no saved tile, cannot be walked to until it streams in.

## The contract

Another kind of movement, by a body of its own, is the contract
`pulsar.npcs.movement` (the `npcs_api` crate), implemented by the plugin that
owns the body. The owner puts a `Mover` in the `World`, says which objects it
moves, and once a frame steers each that is on its way and says whether it is
there, moving or cannot get there. A body that had an order and has none any
more is brought to a stop.

This plugin finds the way. **Mover Path** on the Nav Agent says how:

| Value | The way |
|---|---|
| `Navmesh` (default) | Along the navmesh of the agent's body type, round what is in the way. Give a vehicle a body type wide enough for it |
| `Straight` | A line to the goal. Needs no navmesh |
| `Open` | Through the air, over and round what is in the way, for a body that flies. Needs no navmesh |

The agent's walk and run speed are the speeds asked of the body.

## Driving

The vehicles plugin moves the NPCs whose object is a vehicle, through the same
throttle, brake and steering a player or a script uses.

## Not built

- Ways that go over a navigation link: a mover is told it cannot get there.
- Keeping clear of each other between movers of different kinds: drivers do
  not look out for those who walk, nor the other way round.
- Following roads: a `PatrolRoute` leads a driver along a road an author lays.
