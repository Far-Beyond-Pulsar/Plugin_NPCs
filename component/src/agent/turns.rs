//! Which agents move this frame.
//!
//! Where there are few, all of them. Of very many, one that is far from every
//! player moves in fewer steps, each too small to see from there; when they take
//! longer than the project allows, it looks around less often than that and only
//! goes on as it did in between. Those whose turn it is not are only known by
//! what is written here, which is a small part of what an agent is.

use std::collections::HashMap;
use std::time::Duration;

use glam::{DVec2, DVec3};
use npcs_nav::avoid::Mover;
use npcs_nav::crowd::One;
use pulsar_scenedb::{Entity, World};

use super::{Doing, OnItsWay};
use crate::planets::Ground;
use crate::senses;

/// Fewer agents than this all move every frame.
const FEW: usize = 500;
/// The largest step that is not seen, by how far off it is: two or three
/// pixels. Players of a server see its steps drawn out, so they may be larger.
const UNSEEN: f64 = 0.002;
const UNSEEN_FROM_AFAR: f64 = 0.004;
/// Seconds between two steps at most, and those of one that stands.
const LONGEST: f64 = 0.25;
const STANDING: f64 = 0.1;
/// Who is nearer to a player than this never waits longer for its turn because
/// of the time it takes, and how many times as long others may.
const NEAR: f64 = 15.0;
const SLOWEST: f64 = 16.0;

/// Someone as the others see them.
#[derive(Clone)]
pub(super) struct Seen {
    pub one: One,
    /// Where on a planet they are: nobody in the level pays for it.
    pub on: Option<Box<Spot>>,
}

/// A place on a planet and how one goes there, in the planet's space.
#[derive(Clone)]
pub(super) struct Spot {
    pub planet: u32,
    pub at: DVec3,
    pub velocity: DVec3,
}

impl Seen {
    /// Someone nobody is near to.
    pub const NOWHERE: Self = Self {
        one: One {
            mover: Mover {
                position: DVec2::NAN,
                velocity: DVec2::ZERO,
                radius: 0.0,
                gives_way: false,
            },
            floor: 0.0,
            height: 0.0,
        },
        on: None,
    };

    /// `one`, who is at `at` in the space of `ground`.
    pub fn new(one: One, ground: &Ground, at: DVec3) -> Self {
        let on = ground.planet.map(|planet| {
            Box::new(Spot {
                planet,
                at,
                velocity: ground.across(at, one.mover.velocity),
            })
        });
        Self { one, on }
    }

    /// Have them go with `velocity`, over the ground where they are.
    pub fn go(&mut self, ground: &Ground, velocity: DVec2) {
        self.one.mover.velocity = velocity;
        if let Some(on) = &mut self.on {
            on.velocity = ground.across(on.at, velocity);
        }
    }

    fn go_on(&mut self, seconds: f64) {
        let mover = &mut self.one.mover;
        mover.position += mover.velocity * seconds;
        if let Some(on) = &mut self.on {
            on.at += on.velocity * seconds;
        }
    }
}

/// What is known of an agent between its turns.
pub(super) struct Slot {
    pub instance: Entity,
    pub seen: Seen,
    pub doing: Doing,
    /// Seconds since its last turn and since it last moved.
    waited: f64,
    still: f64,
    pause: Pause,
}

/// The seconds an agent lets pass until its next turn, and between two steps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pause {
    pub turn: f64,
    pub step: f64,
}

/// What an agent does in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Pass {
    Wait,
    /// Go on as it did, for the seconds since it last moved.
    GoOn(f64),
    /// See what to do: the seconds since its last turn, and since it last moved.
    Turn {
        waited: f64,
        still: f64,
    },
}

impl Slot {
    fn new(instance: Entity) -> Self {
        Self {
            instance,
            seen: Seen::NOWHERE,
            doing: Doing::default(),
            waited: 0.0,
            still: 0.0,
            pause: Pause::default(),
        }
    }

    /// Let `seconds` pass.
    pub fn pass(&mut self, seconds: f64) -> Pass {
        self.waited += seconds;
        self.still += seconds;
        if self.waited + seconds * 0.5 >= self.pause.turn {
            return Pass::Turn {
                waited: std::mem::take(&mut self.waited),
                still: std::mem::take(&mut self.still),
            };
        }
        self.seen.go_on(seconds);
        if self.seen.one.mover.velocity == DVec2::ZERO
            || self.still + seconds * 0.5 < self.pause.step
        {
            return Pass::Wait;
        }
        Pass::GoOn(std::mem::take(&mut self.still))
    }
}

#[derive(Default)]
pub(super) struct Turns {
    pub slots: Vec<Slot>,
    /// A slot's agent is not there any more.
    pub stale: bool,
    viewers: Vec<DVec3>,
    has_screen: bool,
    /// How much longer than they have to those who are far wait, less one, for
    /// everyone to be done in time.
    behind: f64,
}

impl Turns {
    /// Have a slot for each agent that ever went somewhere, and see where the
    /// players are.
    pub fn follow(&mut self, world: &World) {
        let count = world.query::<&OnItsWay>().count();
        if count != self.slots.len() || std::mem::take(&mut self.stale) {
            let before = std::mem::take(&mut self.slots).into_iter();
            let mut before: HashMap<Entity, Slot> =
                before.map(|slot| (slot.instance, slot)).collect();
            let all = world.query::<&OnItsWay>();
            let slots = all.map(|(instance, _)| {
                let known = before.remove(&instance);
                known.unwrap_or_else(|| Slot::new(instance))
            });
            self.slots = slots.collect();
        }
        self.viewers.clear();
        if self.slots.len() >= FEW {
            self.viewers = senses::players(world);
            let screen = world
                .asset_viewer()
                .map(|viewer| DVec3::from_array(viewer.eye));
            self.has_screen = screen.is_some();
            self.viewers.extend(screen);
        }
    }

    /// The pauses of an agent that moves at `speed`; without one, it stands.
    pub fn pause(&self, at: DVec3, speed: Option<f64>) -> Pause {
        // Where nobody is known to look, anybody may.
        if self.slots.len() < FEW || self.viewers.is_empty() {
            return Pause::default();
        }
        let Some(speed) = speed else {
            return Pause {
                turn: STANDING,
                step: STANDING,
            };
        };
        let far = self
            .viewers
            .iter()
            .map(|viewer| viewer.distance_squared(at));
        let far = far.fold(f64::INFINITY, f64::min).sqrt();
        let unseen = if self.has_screen {
            UNSEEN
        } else {
            UNSEEN_FROM_AFAR
        };
        let pause = |far: f64| (far * unseen / speed.max(0.1)).min(LONGEST);
        Pause {
            turn: pause(far + (far - NEAR).max(0.0) * self.behind),
            step: pause(far),
        }
    }

    /// A frame of everyone took so long of the `time` there is for it. Those who
    /// are far wait longer from now on when that was too much, and less again
    /// when there is time to spare.
    pub fn took(&mut self, took: Duration, time: Duration) {
        let slower = 1.0 + self.behind;
        let slower = if took > time {
            slower * 1.05
        } else if took < time * 3 / 4 {
            slower / 1.02
        } else {
            slower
        };
        self.behind = slower.clamp(1.0, SLOWEST) - 1.0;
    }

    pub fn set(&mut self, who: usize, seen: Seen, doing: Doing, pause: Pause) {
        let slot = &mut self.slots[who];
        (slot.seen, slot.doing, slot.pause) = (seen, doing, pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    fn many(viewers: Vec<DVec3>) -> Turns {
        let mut turns = Turns {
            viewers,
            ..Turns::default()
        };
        let slot = || Slot::new(Entity::from_bits(1));
        turns.slots.resize_with(FEW, slot);
        turns
    }

    #[test]
    fn who_is_near_a_player_moves_every_frame_and_nobody_takes_steps_that_show() {
        let turns = many(vec![DVec3::ZERO, DVec3::new(500.0, 0.0, 0.0)]);
        let pause = |x: f64| {
            let pause = turns.pause(DVec3::new(x, 0.0, 0.0), Some(1.5));
            assert_eq!(pause.turn, pause.step, "in time");
            pause.step
        };
        assert!(pause(3.0) < FRAME * 1.5);
        for x in [3.0_f64, 20.0, 60.0, 250.0, 460.0, 900.0] {
            let away = x.min((x - 500.0).abs());
            let step = pause(x) * 1.5;
            assert!(
                step <= away * UNSEEN_FROM_AFAR + 1e-9,
                "{step} m at {away} m"
            );
        }
        assert_eq!(pause(5000.0), LONGEST);
    }

    #[test]
    fn everyone_moves_every_frame_where_nobody_is_known_to_look_or_few_are_there() {
        let far = DVec3::splat(1e4);
        let all = Pause::default();
        assert_eq!(many(Vec::new()).pause(far, Some(1.5)), all);
        let mut few = many(vec![DVec3::ZERO]);
        few.slots.truncate(FEW - 1);
        assert_eq!(few.pause(far, Some(1.5)), all);
    }

    #[test]
    fn when_they_take_too_long_who_is_far_has_fewer_turns_and_no_longer_steps() {
        let mut turns = many(vec![DVec3::ZERO]);
        let pause = |turns: &Turns, x: f64| {
            let pause = turns.pause(DVec3::new(x, 0.0, 0.0), Some(1.5));
            assert!(pause.step * 1.5 <= x * UNSEEN_FROM_AFAR + 1e-9);
            pause.turn
        };
        let before = [10.0, 40.0, 80.0].map(|x| pause(&turns, x));
        let time = Duration::from_millis(4);
        for _ in 0..60 {
            turns.took(time * 2, time);
        }
        let after = [10.0, 40.0, 80.0].map(|x| pause(&turns, x));
        assert_eq!(before[0], after[0]);
        assert!(after[1] > before[1] * 2.0, "{before:?} {after:?}");
        assert!(after[2] > after[1] || after[2] == LONGEST);
        // Just in time: as it is. Time to spare: as before, after a while.
        let behind = turns.behind;
        turns.took(time * 9 / 10, time);
        assert_eq!(turns.behind, behind);
        for _ in 0..200 {
            turns.took(time / 2, time);
        }
        assert_eq!([10.0, 40.0, 80.0].map(|x| pause(&turns, x)), before);
    }

    #[test]
    fn no_time_is_lost_between_turns() {
        let slot = |step: f64| {
            let mut slot = Slot::new(Entity::from_bits(1));
            slot.seen.one = One::default();
            slot.seen.one.mover.velocity.x = 2.0;
            slot.pause = Pause { turn: 0.1, step };
            slot
        };
        let mut one = slot(0.1);
        let passed: Vec<Pass> = (0..60).map(|_| one.pass(FRAME)).collect();
        let turn = |pass: &Pass| match pass {
            Pass::Turn { waited, still } => Some((*waited, *still)),
            _ => None,
        };
        let turns: Vec<_> = passed.iter().filter_map(turn).collect();
        assert_eq!(turns.len(), 10);
        assert!(turns.iter().all(|(waited, still)| waited == still));
        assert!((turns.iter().map(|turn| turn.0).sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(
            passed.iter().filter(|pass| **pass == Pass::Wait).count(),
            50
        );
        // The others were told that it goes on, in the frames between.
        let walked = one.seen.one.mover.position.x;
        assert!((walked - 2.0 * FRAME * 50.0).abs() < 1e-9, "{walked}");

        // Two steps between turns: each moves it for the time since the last.
        let mut one = slot(2.0 * FRAME);
        let passed: Vec<Pass> = (0..60).map(|_| one.pass(FRAME)).collect();
        let moved = passed.iter().map(|pass| match pass {
            Pass::Wait => 0.0,
            Pass::GoOn(still) | Pass::Turn { still, .. } => *still,
        });
        assert!((moved.sum::<f64>() - 1.0).abs() < 1e-9);
        assert_eq!(passed.iter().filter_map(turn).count(), 10);
        let steps = passed.iter().filter(|pass| matches!(pass, Pass::GoOn(_)));
        assert_eq!(steps.count(), 20);
        // One that stands has no steps to take.
        one.seen.one.mover.velocity = DVec2::ZERO;
        assert!((0..60).all(|_| !matches!(one.pass(FRAME), Pass::GoOn(_))));
    }
}
