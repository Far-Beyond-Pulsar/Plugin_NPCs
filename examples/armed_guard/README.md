# Armed Guard

A guard without a weapon, a weapon, and an intruder. Nothing in the behavior says "fetch a weapon, then attack": it
has three actions with what each needs and changes, and one goal, and the Plan card finds the order.

```
cargo run --release -p pulsar_engine -- --project-path plugins/vendor/npcs/examples/armed_guard
```

Press Play. The guard (blue) runs to the weapon (yellow), takes a second over it, and runs to the intruder (red).

The behavior is `plugins/NPCs/behaviors/ArmedGuard.behavior`, which comes with the plugin:

| Action | Needs | Changes |
|---|---|---|
| Go to the weapon | Armed is no, Weapon is set | At Weapon is yes, for as long as the plan lasts |
| Pick it up | At Weapon is yes | Armed is yes |
| Attack | Armed is yes, Target is set | Target is cleared (hoped: it tries again while the intruder is seen) |

The goal is *Intruder gone*: it applies while Target is set and wants Target not set. Target is filled by the `seen`
sense, Weapon by the `nearest` sense.

## Take the weapon away

Open the behavior, choose *Watch* and this guard, and:

- set **Armed** to `no` while it attacks: it plans again and goes back for the weapon;
- or remove the **Weapon** object while the guard is on its way to it: it plans again, finds no way, and patrols.

*Watch* says "planned again: what it knows changed" both times.

## What stands in for what

- The weapon is an object with an *Activity Spot* component: the `nearest` sense finds objects by a component's class,
  and there is no weapon component. Any other Activity Spot would count as a weapon.
- Picking it up only sets **Armed**. The weapon stays where it lies.
- The attack is a run up to the intruder.

The level is read by `tests/armed_guard.rs`, which plays it without a window:

```
cargo test --release -p npcs_plugin --test armed_guard -- --nocapture
```
