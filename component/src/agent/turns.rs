//! Which agents move this frame.
//!
//! Where there are few, all of them. Of very many, one that is far from every
//! player moves in fewer steps, each too small to see from there; when they take
//! longer than the project allows, in fewer still. Those whose turn it is not
//! are only known by what is written here, which is a small part of what an
//! agent is.

use std::collections::HashMap;
use std::time::Duration;

use glam::DVec3;
use npcs_nav::crowd::One;
use pulsar_scenedb::{Entity, World};

use super::{Doing, OnItsWay};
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
/// Who is nearer to a player than this never waits longer for the time it
/// takes, and how many times as long others may.
const NEAR: f64 = 15.0;
const SLOWEST: f64 = 16.0;

/// What is known of an agent between its turns.
pub(super) struct Slot {
    pub instance: Entity,
    pub one: One,
    pub doing: Doing,
    /// Seconds since its last turn, and those it lets pass.
    waited: f64,
    pause: f64,
}

impl Slot {
    fn new(instance: Entity) -> Self {
        Self {
            instance,
            one: nowhere(),
            doing: Doing::default(),
            waited: 0.0,
            pause: 0.0,
        }
    }

    /// Let `seconds` pass. Says how long it was when its turn has come.
    pub fn pass(&mut self, seconds: f64) -> Option<f64> {
        self.waited += seconds;
        if self.waited + seconds * 0.5 >= self.pause {
            return Some(std::mem::take(&mut self.waited));
        }
        let mover = &mut self.one.mover;
        mover.position += mover.velocity * seconds;
        None
    }
}

/// Someone nobody is near to.
pub(super) fn nowhere() -> One {
    let mut one = One::default();
    one.mover.position.x = f64::NAN;
    one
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

    /// Seconds that `one` lets pass until it moves again, at `speed`; without
    /// one, it stands.
    pub fn pause(&self, at: DVec3, speed: Option<f64>) -> f64 {
        // Where nobody is known to look, anybody may.
        if self.slots.len() < FEW || self.viewers.is_empty() {
            return 0.0;
        }
        let Some(speed) = speed else {
            return STANDING;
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
        let far = far + (far - NEAR).max(0.0) * self.behind;
        (far * unseen / speed.max(0.1)).min(LONGEST)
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

    pub fn set(&mut self, who: usize, one: One, doing: Doing, pause: f64) {
        let slot = &mut self.slots[who];
        (slot.one, slot.doing, slot.pause) = (one, doing, pause);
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
        let pause = |x: f64| turns.pause(DVec3::new(x, 0.0, 0.0), Some(1.5));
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
        assert_eq!(many(Vec::new()).pause(far, Some(1.5)), 0.0);
        let mut few = many(vec![DVec3::ZERO]);
        few.slots.truncate(FEW - 1);
        assert_eq!(few.pause(far, Some(1.5)), 0.0);
    }

    #[test]
    fn when_they_take_too_long_who_is_far_waits_longer_and_who_is_near_does_not() {
        let mut turns = many(vec![DVec3::ZERO]);
        let pause = |turns: &Turns, x: f64| turns.pause(DVec3::new(x, 0.0, 0.0), Some(1.5));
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
        let mut slot = Slot::new(Entity::from_bits(1));
        slot.one = One::default();
        slot.one.mover.velocity.x = 2.0;
        slot.pause = 0.1;
        let turns: Vec<f64> = (0..60).filter_map(|_| slot.pass(FRAME)).collect();
        assert_eq!(turns.len(), 10);
        assert!((turns.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // The others were told that it goes on, in the frames between.
        let walked = slot.one.mover.position.x;
        assert!((walked - 2.0 * FRAME * 50.0).abs() < 1e-9, "{walked}");
    }
}
