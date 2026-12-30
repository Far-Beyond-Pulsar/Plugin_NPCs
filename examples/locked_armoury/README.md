# Locked Armoury

A guard without a weapon, a weapon in a locked armoury, a key, and an intruder. The guard's behavior is a Task Network:
it says once how each thing is done, and the guard never starts a way that it cannot finish.

```
cargo run --release -p pulsar_engine -- --project-path plugins/vendor/npcs/examples/locked_armoury
```

Press Play. The guard (blue) runs to the armoury door (brown, on the left), unlocks it, takes the weapon (yellow) and
runs to the intruder (red). It fires until it is empty, loads its two magazines one after the other, and when the last
is spent it raises the alarm (orange) through the hall door and takes cover.

The behavior is `behaviors/Guard.behavior`:

| Task / method | Fits when | Steps |
|---|---|---|
| **Be a guard** / Fight | Target is set | Do Attack |
| / Investigate | Noise is set | Go to the noise, Look around, Forget the noise |
| / Patrol | | Follow the route, Rest |
| **Attack** / Shoot | Armed, Ammo above 0 | Go to the target, Shout a warning, Fire |
| / Reload | Armed, Ammo below 1, Magazines above 0 | Load a magazine, Do Attack |
| / Fetch a weapon | not Armed, Weapon is set, Ammo above 0 | Do Reach (the weapon), Pick it up, Do Attack |
| / Raise the alarm | Alarm Raised is no | Do Reach (the alarm), Pull the alarm |
| / Hold | | Take cover, Rest |
| **Reach** (Thing, Door, Open) / Walk there | Open | Go to it |
| / Unlock the door first | Has Key | Go to the door, Unlock the door, Go to it |

Fire takes one from Ammo, and Load a magazine takes one from Magazines and sets Ammo to 6, so the planner knows when
the guard will be empty.

## Take the key away

- Open the behavior and select the **Guard** card. Under *Try it*, set the values by hand to see the plan and why each
  way before it was passed over. The seven cases of the tests at the right cover each way to fight.
- Select the guard in the level and set its value **Has Key** to no. It does not walk to the armoury at all. It raises
  the alarm, because the hall is open.
- Choose *Watch* and this guard, and set **Has Key** to no while it runs to the armoury door: it plans again.

## What stands in for what

- The weapon is an object with an *Activity Spot* component, as in the Armed Guard example, and stays where it lies.
- The doors are only marks. Whether they are open is a memory value of the guard, and unlocking one sets it.
- Firing, loading and the other steps are waits. The intruder does not fall, so the guard fires again.

The level is read by `tests/locked_armoury.rs`, which plays it without a window:

```
cargo test --release -p npcs_plugin --test locked_armoury -- --nocapture
```
