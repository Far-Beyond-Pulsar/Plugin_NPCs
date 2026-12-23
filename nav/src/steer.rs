//! A small network that steers someone through a crowd.
//!
//! It is told where someone wants to go, the wall beside them and up to eight
//! others, and answers with a velocity. It learned by walking in made-up
//! crowds and following what went wrong back through time
//! (`nav/training/steer.py`): nobody showed it how. It knows bodies of 0.35 m
//! that walk; other sizes and speeds are told to it as if they were those.

use std::sync::LazyLock;

use glam::DVec2;

use crate::avoid::Mover;
use crate::crowd::MOST;

/// How many it steers at once.
pub const WIDE: usize = 8;
/// The body it learned with, metres, and the fastest it walked, m/s.
const RADIUS: f64 = 0.35;
const SPEED: f64 = 1.8;
/// How far others and walls count, in the metres it learned with.
const REACH: f32 = 4.0;
const WALL_REACH: f32 = 3.0;
/// What it is told of each of the others, and of the one it steers.
const OTHER: usize = 7;
const OWN: usize = 6;
/// Numbers between its layers.
const INNER: usize = 32;

/// What someone in a crowd sees, turned so that they want to go along +X.
#[derive(Clone, Copy)]
pub struct Around {
    others: [[f32; OTHER]; MOST],
    count: usize,
    own: [f32; OWN],
    /// The way wanted, and how many real metres a second its metre is.
    ahead: DVec2,
    unit: f64,
}

impl Default for Around {
    fn default() -> Self {
        Self {
            others: [[0.0; OTHER]; MOST],
            count: 0,
            own: [0.0; OWN],
            ahead: DVec2::X,
            unit: 1.0,
        }
    }
}

impl Around {
    /// `wall` is from the nearest wall to `me`.
    pub fn new(me: &Mover, wanted: DVec2, wall: Option<DVec2>) -> Self {
        let speed = wanted.length();
        let ahead = wanted.normalize_or(DVec2::X);
        let size = me.radius.max(0.01) / RADIUS;
        // Someone who runs is told of as walking in slow motion.
        let unit = size * (speed / size / SPEED).max(1.0);
        let along = turned(me.velocity, ahead) / unit;
        let mut own = [
            (speed / unit) as f32,
            along.x as f32,
            along.y as f32,
            0.0,
            0.0,
            0.0,
        ];
        if let Some(wall) = wall {
            let near = (1.0 - (wall.length() / size) as f32 / WALL_REACH).max(0.0);
            let from = turned(wall.normalize_or_zero(), ahead).as_vec2() * near;
            (own[3], own[4], own[5]) = (near * near, from.x, from.y);
        }
        Self {
            own,
            ahead,
            unit,
            ..Self::default()
        }
    }

    pub fn add(&mut self, me: &Mover, other: &Mover) {
        // As far as two of the size it knows would be.
        let size = (me.radius + other.radius).max(0.02) / (RADIUS * 2.0);
        let to = (turned(other.position - me.position, self.ahead) / size).as_vec2();
        let closing = (turned(other.velocity - me.velocity, self.ahead) / self.unit).as_vec2();
        let near = 1.0 - to.length() / REACH;
        if near <= 0.0 || self.count == MOST {
            return;
        }
        // When they are closest, and how close that is.
        let when = (-to.dot(closing) / (closing.length_squared() + 1e-3)).clamp(0.0, 4.0);
        let miss = (1.0 - (to + closing * when).length()).max(0.0);
        self.others[self.count] = [
            to.x / REACH,
            to.y / REACH,
            closing.x,
            closing.y,
            near,
            when * 0.25,
            miss,
        ];
        self.count += 1;
    }
}

/// `v` seen by someone who looks along `ahead`.
fn turned(v: DVec2, ahead: DVec2) -> DVec2 {
    DVec2::new(v.dot(ahead), ahead.perp_dot(v))
}

struct Layer<const IN: usize, const OUT: usize> {
    weights: [[f32; IN]; OUT],
    bias: [f32; OUT],
}

struct Net {
    other: Layer<OTHER, INNER>,
    inner: Layer<INNER, INNER>,
    all: Layer<{ INNER + OWN }, INNER>,
    out: Layer<INNER, 2>,
}

static NET: LazyLock<Net> = LazyLock::new(|| {
    let mut numbers = include_bytes!("../steer.net")
        .chunks_exact(4)
        .map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]]));
    // How many layers there are.
    numbers.next();
    Net {
        other: Layer::read(&mut numbers),
        inner: Layer::read(&mut numbers),
        all: Layer::read(&mut numbers),
        out: Layer::read(&mut numbers),
    }
});

/// One number of each of those steered at once.
type Lane = [f32; WIDE];

impl<const IN: usize, const OUT: usize> Layer<IN, OUT> {
    fn read(numbers: &mut impl Iterator<Item = f32>) -> Self {
        let mut next = || numbers.next().expect("the network is whole");
        let size = [next(), next()].map(|n| n as usize);
        assert_eq!(size, [IN, OUT], "a layer of another size");
        Self {
            weights: std::array::from_fn(|_| std::array::from_fn(|_| next())),
            bias: std::array::from_fn(|_| next()),
        }
    }

    #[inline(always)]
    fn run<const FUSED: bool>(&self, input: &[Lane; IN], cut: bool) -> [Lane; OUT] {
        let mut output = [[0.0; WIDE]; OUT];
        for ((weights, bias), output) in self.weights.iter().zip(&self.bias).zip(&mut output) {
            let mut sum = [*bias; WIDE];
            for (weight, input) in weights.iter().zip(input) {
                for (sum, input) in sum.iter_mut().zip(input) {
                    *sum = if FUSED {
                        weight.mul_add(*input, *sum)
                    } else {
                        weight * input + *sum
                    };
                }
            }
            *output = if cut { sum.map(|n| n.max(0.0)) } else { sum };
        }
        output
    }
}

/// The velocities it chooses.
pub fn steer(around: &[Around; WIDE]) -> [DVec2; WIDE] {
    let net = &*NET;
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
        // SAFETY: the processor has AVX2 and FMA.
        return unsafe { think_avx2(net, around) };
    }
    think::<{ cfg!(target_arch = "aarch64") }>(net, around)
}

/// [`think`], compiled for wider registers.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn think_avx2(net: &Net, around: &[Around; WIDE]) -> [DVec2; WIDE] {
    think::<true>(net, around)
}

#[inline(always)]
fn think<const FUSED: bool>(net: &Net, around: &[Around; WIDE]) -> [DVec2; WIDE] {
    let mut all = [[0.0; WIDE]; INNER + OWN];
    let most = around.iter().map(|one| one.count).max().unwrap_or(0);
    for other in 0..most {
        let told: [Lane; OTHER] =
            std::array::from_fn(|n| std::array::from_fn(|one| around[one].others[other][n]));
        let near = told[4];
        let inner = net.other.run::<FUSED>(&told, true);
        let inner = net.inner.run::<FUSED>(&inner, true);
        for (all, inner) in all.iter_mut().zip(&inner) {
            for one in 0..WIDE {
                all[one] += inner[one] * near[one];
            }
        }
    }
    for (n, all) in all[INNER..].iter_mut().enumerate() {
        *all = std::array::from_fn(|one| around[one].own[n]);
    }
    let inner = net.all.run::<FUSED>(&all, true);
    let [along, aside] = net.out.run::<FUSED>(&inner, false);
    std::array::from_fn(|one| {
        let (told, speed) = (&around[one], around[one].own[0]);
        let velocity = DVec2::new(f64::from(along[one] + speed), f64::from(aside[one]));
        let velocity = velocity.clamp_length_max(f64::from(speed)) * told.unit;
        told.ahead.rotate(velocity)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crowd::{Crowd, One};

    /// Place, velocity, wanted velocity and answer of people beside a wall
    /// along x: `nav/training/steer.py nav/steer.net answers`.
    #[rustfmt::skip]
    const TAUGHT: [[f64; 8]; 10] = [
        [0.025, 0.679, -0.683, -0.815, -0.558, 0.913, -0.862, 0.635],
        [0.955, 0.545, 0.270, -1.095, 0.023, 0.833, -0.014, 0.833],
        [1.760, 0.675, -1.114, 0.036, 0.335, 0.580, 0.665, -0.080],
        [2.601, 0.664, -0.081, 1.001, -0.980, 0.099, -0.961, -0.217],
        [3.659, 0.594, 0.310, 0.034, 0.019, 0.891, 0.828, 0.329],
        [-0.039, 1.656, -0.008, -0.606, -0.333, 0.236, -0.383, 0.142],
        [0.851, 1.689, -1.172, -0.738, -1.058, -0.270, -0.865, 0.667],
        [1.801, 1.711, 0.461, -0.719, -0.425, -0.840, -0.934, -0.117],
        [2.799, 1.759, -0.313, -1.191, 0.759, -0.289, 0.810, 0.057],
        [3.624, 1.798, 0.792, -0.829, 1.149, 0.216, 0.965, 0.661],
    ];

    fn people(size: f64, faster: f64) -> Vec<Mover> {
        let mover = |[x, z, vx, vz, ..]: [f64; 8]| Mover {
            position: DVec2::new(x, z) * size,
            velocity: DVec2::new(vx, vz) * faster,
            radius: RADIUS * size,
            gives_way: true,
        };
        TAUGHT.map(mover).to_vec()
    }

    fn answers(size: f64, faster: f64) -> Vec<DVec2> {
        let people = people(size, faster);
        let one = |&mover| One {
            mover,
            floor: 0.0,
            height: 1.8,
        };
        let crowd = Crowd::new(people.iter().map(one).collect());
        let around: Vec<Around> = (people.iter().zip(TAUGHT).enumerate())
            .map(|(who, (me, [.., x, z, _, _]))| {
                let wall = DVec2::new(0.0, me.position.y);
                let mut around = Around::new(me, DVec2::new(x, z) * faster, Some(wall));
                for (other, _) in crowd.near(who, 1.8 * size).iter() {
                    around.add(me, &people[other]);
                }
                around
            })
            .collect();
        let both = [0, 2].map(|first| steer(around[first..first + WIDE].try_into().unwrap()));
        [&both[0][..], &both[1][WIDE - 2..]].concat()
    }

    #[test]
    fn steers_as_it_was_taught() {
        for (answer, [.., x, z]) in answers(1.0, 1.0).into_iter().zip(TAUGHT) {
            assert!(
                answer.distance(DVec2::new(x, z)) < 2e-3,
                "{answer} is not {x}, {z}"
            );
        }
    }

    #[test]
    fn a_crowd_of_another_size_does_the_same_in_its_size() {
        for (answer, [.., x, z]) in answers(1.5, 1.5).into_iter().zip(TAUGHT) {
            let same = DVec2::new(x, z) * 1.5;
            assert!(answer.distance(same) < 5e-3, "{answer} is not {same}");
        }
    }

    #[test]
    fn every_processor_steers_alike() {
        let mut around = [Around::default(); WIDE];
        let people = people(1.0, 1.0);
        for (who, around) in around.iter_mut().enumerate() {
            *around = Around::new(&people[who], DVec2::new(1.2, 0.3), None);
            around.add(&people[who], &people[who + 1]);
        }
        let plain = think::<false>(&NET, &around);
        for (a, b) in steer(&around).into_iter().zip(plain) {
            assert!(a.distance(b) < 1e-4, "{a} is not {b}");
        }
    }
}
