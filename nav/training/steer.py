"""Trains `nav/steer.net`, the network of `nav/src/steer.rs` that steers someone
through a crowd.

    pip install jax optax
    python nav/training/steer.py nav/steer.net [steps]

It walks made-up crowds and follows what went wrong back through time, so it
needs no examples. 1500 steps take a quarter of an hour on four cores. What
the network is told (`act`) has to stay the same as in `steer.rs`: a test there
compares the two, and has to have the numbers this prints after a training:

    python nav/training/steer.py nav/steer.net answers
"""

import sys
import time

import jax
import jax.numpy as jnp
import numpy as np

# The same as in steer.rs and crowd.rs.
MOST, REACH, WALL_REACH, INNER, HASTE = 8, 4.0, 3.0, 32, 8.0
RADIUS, WALK = 0.35, 1.4
PEOPLE, CROWDS, SECONDS, FRAME = 24, 24, 6.0, 0.1


def length(v):
    return jnp.sqrt((v**2).sum(-1) + 1e-9)


def start(key):
    sizes = [(7, INNER), (INNER, INNER), (INNER + 6, INNER), (INNER, 2)]
    layers = []
    for i, (into, out) in enumerate(sizes):
        key, own = jax.random.split(key)
        scale = np.sqrt(2 / into) * (0.05 if i == 3 else 1)
        weights = jax.random.normal(own, (out, into)) * scale
        layers.append((weights, jnp.zeros(out)))
    return layers


def layer(net, i, x):
    return x @ net[i][0].T + net[i][1]


def closest_on(point, wall):
    way = wall[1] - wall[0]
    along = jnp.clip((point - wall[0]) @ way / (way @ way + 1e-9), 0, 1)
    return wall[0] + way * along


def from_walls(places, walls):
    """From each wall to each place."""
    each = jax.vmap(lambda at: jax.vmap(lambda wall: closest_on(at, wall))(walls))
    return places[:, None] - each(places)


def act(net, places, moving, wanted, walls):
    """Everyone's next velocity: `steer` in steer.rs."""
    speed = jnp.linalg.norm(wanted, axis=-1) + 1e-9
    cos, sin = wanted[:, 0] / speed, wanted[:, 1] / speed

    def turned(v):
        c, s = cos[:, None], sin[:, None]
        return v[..., 0] * c + v[..., 1] * s, v[..., 1] * c - v[..., 0] * s

    # The nearest others.
    to = places[None] - places[:, None]
    away = (to**2).sum(-1) + jnp.eye(len(places)) * 1e6
    _, nearest = jax.lax.top_k(-jax.lax.stop_gradient(away), MOST)
    to = jnp.take_along_axis(to, nearest[..., None], 1)
    closing = jnp.take_along_axis(moving[None] - moving[:, None], nearest[..., None], 1)
    near = jnp.maximum(1 - length(to) / REACH, 0)
    counts = (near > 0) * 1.0
    when = -(to * closing).sum(-1) / ((closing**2).sum(-1) + 1e-3)
    when = jnp.clip(when, 0, 4)
    miss = jnp.maximum(1 - length(to + closing * when[..., None]), 0)
    told = [*turned(to / REACH), *turned(closing), near, when * 0.25, miss]
    told = jnp.stack([number * counts for number in told], -1)
    others = jax.nn.relu(layer(net, 0, told))
    others = jax.nn.relu(layer(net, 1, others))
    others = (others * near[..., None]).sum(1)

    # The nearest wall, and oneself.
    off = from_walls(places, walls)
    distance = length(off)
    wall = jnp.argmin(distance, 1)[:, None]
    distance = jnp.take_along_axis(distance, wall, 1)[:, 0]
    distance = jnp.minimum(distance, WALL_REACH)
    off = jnp.take_along_axis(off, wall[..., None], 1)[:, 0] / (distance[:, None] + 1e-4)
    close = jnp.maximum(1 - distance / WALL_REACH, 0)
    flat = lambda v: [part[:, 0] for part in turned(v[:, None])]
    own = [speed, *flat(moving), close * close, *flat(off * close[:, None])]
    all_told = jnp.concatenate([others, jnp.stack(own, -1)], -1)
    out = layer(net, 3, jax.nn.relu(layer(net, 2, all_told)))

    # A change to the wanted velocity, never faster than it.
    along, aside = out[:, 0] + speed, out[:, 1]
    slower = jnp.minimum(1, speed / jnp.sqrt(along**2 + aside**2 + 1e-9))
    along, aside = along * slower, aside * slower
    return jnp.stack([along * cos - aside * sin, along * sin + aside * cos], -1)


def scene(rng, count):
    """Places, goals, where to pass on the way there, walls and speeds."""
    kind = rng.integers(0, 4)
    far_away = [[1e3, 1e3], [1e3 + 1, 1e3]]
    walls = np.array([far_away] * 4, np.float32)
    if kind == 0:  # everyone to somewhere else
        side = np.sqrt(count / rng.uniform(0.08, 0.6))
        places = rng.uniform(0, side, (count, 2))
        way = rng.uniform(0, 2 * np.pi, count)
        goals = places + np.stack([np.cos(way), np.sin(way)], -1) * 40
        through = goals
    elif kind == 1:  # a circle swaps sides
        way = np.arange(count) / count * 2 * np.pi
        radius = max(4, count * 0.9 / (2 * np.pi))
        places = np.stack([np.cos(way), np.sin(way)], -1) * radius
        places += rng.normal(0, 0.1, (count, 2))
        goals = -places * 1.5
        through = goals
    elif kind == 2:  # a corridor, both ways
        wide = rng.uniform(3, 7)
        left = rng.random(count) < 0.5
        half = count / rng.uniform(0.3, 0.8) / wide / 2 + 1
        x = np.where(left, rng.uniform(-half, -1, count), rng.uniform(1, half, count))
        places = np.stack([x, rng.uniform(0.5, wide - 0.5, count)], -1)
        goals = places + np.stack([np.where(left, 60, -60), np.zeros(count)], -1)
        through = goals
        walls[0], walls[1] = [[-90, 0], [90, 0]], [[-90, wide], [90, wide]]
    else:  # a door, both ways or one
        half = rng.uniform(0.8, 1.5)
        left = rng.random(count) < rng.choice([0.5, 1.0])
        x = np.where(left, rng.uniform(-7, -0.8, count), rng.uniform(0.8, 7, count))
        places = np.stack([x, rng.uniform(-3.5, 3.5, count)], -1)
        goals = np.stack([np.where(left, 30, -30), places[:, 1]], -1)
        opening = np.clip(places[:, 1], 0.5 - half, half - 0.5)
        through = np.stack([np.zeros(count), opening], -1)
        walls[0], walls[1] = [[0, -20], [0, -half]], [[0, half], [0, 20]]
    # Nobody starts on top of another.
    for _ in range(30):
        to = places[None] - places[:, None]
        away = np.sqrt((to**2).sum(-1)) + np.eye(count) * 9
        over = np.maximum(0.75 - away, 0) / np.maximum(away, 1e-3)
        places = places - (to * over[..., None] * 0.5).sum(1)
    return places, goals, through, walls, WALK * rng.uniform(0.7, 1.3, count), kind == 3


@jax.custom_vjp
def fade(state):
    """What happened long before counts for less."""
    return state


fade.defvjp(lambda x: (x, None), lambda _, g: (jax.tree.map(lambda a: a * 0.93, g),))


def walk(net, places, goals, through, walls, speeds, is_door):
    """What went wrong in a crowd: lost time, bodies and walls touched, haste."""

    def want(at):
        other_side = jnp.sign(goals[:, 0]) != jnp.sign(at[:, 0])
        before = is_door & (jnp.abs(at[:, 0]) > 0.3) & other_side
        to = jnp.where(before[:, None], through, goals) - at
        return to / (jnp.linalg.norm(to, axis=-1, keepdims=True) + 1e-6) * speeds[:, None]

    def step(state, _):
        at, moving = fade(state)
        wanted = want(at)
        change = act(net, at, moving, wanted, walls) - moving
        change *= jnp.minimum(1, HASTE * FRAME / length(change))[:, None]
        moving = moving + change
        at = at + moving * FRAME
        to = at[None] - at[:, None]
        away = length(to) + jnp.eye(len(at)) * 9
        touch = jnp.maximum(0.75 - away, 0)
        wall = jnp.maximum(RADIUS + 0.03 - length(from_walls(at, walls)), 0).sum(-1)
        progress = (moving * wanted).sum(-1) / speeds**2
        cost = (
            (1 - progress)
            + 6 * touch.sum(-1)
            + 40 * (touch**2).sum(-1)
            + 20 * wall
            + 0.004 * (change**2).sum(-1) / FRAME**2
        )
        # Those who still touch are pushed apart, as in crowd.rs.
        over = jnp.maximum(2 * RADIUS - away, 0) / away
        at = at - (to * over[..., None] * 0.4).sum(1)
        return (at, moving), (cost.mean(), progress.mean(), (away < 0.6).sum(-1).mean())

    first = (places, want(places) * 0.5)
    steps = round(SECONDS / FRAME)
    _, (cost, progress, deep) = jax.lax.scan(jax.checkpoint(step), first, None, length=steps)
    return cost.mean(), (progress.mean(), deep.mean())


def save(net, path):
    """How many layers, then of each its two sizes, weights and biases."""
    numbers = [np.array([len(net)], np.float32)]
    for weights, bias in net:
        numbers.append(np.array(weights.shape[::-1], np.float32))
        numbers += [np.asarray(weights, np.float32).ravel(), np.asarray(bias, np.float32)]
    np.concatenate(numbers).astype("<f4").tofile(path)


def load(path):
    numbers = np.fromfile(path, "<f4")
    net, at = [], 1
    for _ in range(int(numbers[0])):
        into, out = int(numbers[at]), int(numbers[at + 1])
        at += 2
        weights = numbers[at : at + into * out].reshape(out, into)
        at += into * out
        net.append((jnp.asarray(weights), jnp.asarray(numbers[at : at + out])))
        at += out
    return net


def main(path, steps):
    import optax

    net = start(jax.random.PRNGKey(0))
    slower = optax.cosine_decay_schedule(3e-3, steps, 0.03)
    learning = optax.chain(optax.clip_by_global_norm(1.0), optax.adam(slower))
    memory = learning.init(net)

    def wrong(net, crowds):
        cost, (progress, deep) = jax.vmap(lambda *crowd: walk(net, *crowd))(*crowds)
        return cost.mean(), (progress.mean(), deep.mean())

    @jax.jit
    def learn(net, memory, crowds):
        (cost, seen), slope = jax.value_and_grad(wrong, has_aux=True)(net, crowds)
        change, memory = learning.update(slope, memory)
        return optax.apply_updates(net, change), memory, jnp.array([cost, *seen])

    rng = np.random.default_rng(1)
    began, average = time.time(), None
    for step in range(steps):
        crowds = [np.stack(part) for part in zip(*(scene(rng, PEOPLE) for _ in range(CROWDS)))]
        crowds = [jnp.asarray(part, None if part.dtype == bool else jnp.float32) for part in crowds]
        net, memory, seen = learn(net, memory, crowds)
        average = seen if average is None else average * 0.97 + seen * 0.03
        if step % 100 == 0 or step == steps - 1:
            cost, progress, deep = average
            took = time.time() - began
            print(f"{step}: cost {cost:.4f}, progress {progress:.3f}, "
                  f"deep overlaps {deep:.4f}, {took:.0f} s", flush=True)
            save(net, path)


def answers(path):
    """What `steers_as_it_was_taught` in steer.rs holds: of each of ten people
    beside a wall the place, velocity, wanted velocity and answer."""
    rng = np.random.default_rng(7)
    places = np.stack([np.arange(10) % 5 * 0.9, np.arange(10) // 5 * 1.1 + 0.6], -1)
    places += rng.uniform(-0.1, 0.1, places.shape)
    moving, wanted = rng.uniform(-1.2, 1.2, (2, 10, 2))
    told = [np.round(part, 3) for part in (places, moving, wanted)]
    walls = jnp.array([[[-50.0, 0.0], [50.0, 0.0]]])
    answer = act(load(path), *(jnp.asarray(part, jnp.float32) for part in told), walls)
    for row in np.concatenate([*told, answer], -1):
        print("[" + ", ".join(f"{number:.3f}" for number in row) + "],")


if __name__ == "__main__":
    if sys.argv[2:] == ["answers"]:
        answers(sys.argv[1])
    else:
        main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 1500)
