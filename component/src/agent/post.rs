//! Going back to where it stood: for an agent that is set to, a guard at a
//! post first of all, when others have pushed it from there.

use glam::{DVec2, DVec3};

use pulsar_scenedb::{Entity, World};

use super::{Goal, Going, LOOK_AGAIN, NavAgentComponent, OnItsWay, show_to_players};
use crate::open::Movement;
use crate::planets::Ground;

/// Seconds it is away before it goes back: those who push it pass.
const WAIT: f32 = 1.0;
/// Further off than this, metres, it was put there and not pushed: it stays.
const LEASH: f64 = 8.0;

/// Note where an agent that stands has its place, and send it back there when
/// it is off it and `is_free` says that nobody is on it. `near` is how close
/// counts as there, metres.
pub(super) fn keep(
    going: &mut Going,
    ground: &Ground,
    position: DVec3,
    near: f64,
    seconds: f64,
    is_free: impl FnOnce(DVec3) -> bool,
) {
    if going.goal.is_some() {
        return;
    }
    let off = going.post.map(|post| (post, position.distance(post)));
    let Some((post, off)) = off.filter(|&(_, off)| off <= LEASH) else {
        (going.post, going.away) = (Some(position), 0.0);
        return;
    };
    if off <= near + SLACK {
        going.away = 0.0;
        return;
    }
    going.away += seconds as f32;
    if going.away < WAIT {
        return;
    }
    going.away = 0.0;
    if !is_free(post) {
        return;
    }
    // Nobody asked for this way, so nobody is told how it ends.
    (going.goal, going.point) = (Some(Goal::Point(ground.to_world(post))), Some(post));
    (going.returning, going.reported, going.stands) = (true, true, false);
    (going.route, going.search, going.is_stage) = (None, None, false);
    (going.since, going.stuck, going.revision) = (LOOK_AGAIN, 0.0, 0);
    going.pace = DVec2::ZERO;
}

/// So much further than "there" is still its place, metres.
const SLACK: f64 = 0.1;

/// Have those that go back to their place among the walkers from the start:
/// one that was never sent anywhere is pushed too. So are those that fly or swim,
/// who get out of the way of others from the start.
pub(super) fn follow(world: &mut World) {
    let new: Vec<Entity> = world
        .query::<&NavAgentComponent>()
        .filter(|(instance, agent)| {
            let joins = agent.returns_to_place || agent.movement != Movement::Walking;
            joins && world.get::<OnItsWay>(*instance).is_none()
        })
        .map(|(instance, _)| instance)
        .collect();
    for instance in new {
        world.insert(instance, OnItsWay::default());
        show_to_players(world, instance);
    }
}
