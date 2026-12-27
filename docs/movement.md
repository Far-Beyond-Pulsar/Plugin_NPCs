# Movement other than walking (proposal, not built)

For [issue #33](https://github.com/Far-Beyond-Pulsar/Plugin_NPCs/issues/33).
NPCs walk a navmesh with links. They do not fly, swim or drive.

## Order

1. **Driving.** The vehicles plugin already moves the body and takes the same
   inputs from a player or a script. What is missing is only where to go and
   how to steer there.
2. **Flying.** Needs a way of its own to find paths through open space; no
   engine or plugin has one yet.
3. **Swimming.** Flying, held inside water.

Nothing of the three is worth building before a game needs it.

## One behavior for all

A behavior never says how an NPC moves. **Move To**, **Follow** and **Patrol**
ask the agent to go to a goal, and read back the same `Idle`, `Moving`,
`Arrived` and `Failed`, with the same two events. That stays the whole seam:

- an NPC's body says how it moves, not its behavior;
- walking stays as it is, inside this plugin;
- another kind of movement is a contract this plugin declares (it gets an
  `api` crate then) and the plugin that owns the body implements: given a
  goal, where it is and how long the frame is, it steers and says whether it
  is there, on its way or cannot get there.

So a behavior written for a guard on foot runs unchanged on a driver. A card
that only makes sense for one kind (a jump link, a landing) belongs to the
level or to that kind's own plugin, not to the behavior.

## Open

- Whether a driving NPC follows authored routes and roads first, or finds its
  own way over the navmesh.
- How avoidance works between movers of different kinds.
