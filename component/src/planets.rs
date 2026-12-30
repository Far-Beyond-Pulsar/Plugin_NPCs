//! The planets of a level, for who walks round them.
//!
//! What pulls toward its own middle ([`pulsar_gravity::Well`]) has ground all
//! the way round. Whoever is in its reach walks on navmeshes of its own, which
//! are in its frame: it may move and turn, and they stay as they are
//! ([`npcs_nav::ball`]). Everything else about an agent is the same on a
//! planet and in the level; where things are is told by its [`Ground`].

use std::sync::LazyLock;

use glam::{DQuat, DVec2, DVec3, EulerRot};
use npcs_nav::{Body, Grid, Place};
use pulsar_gravity::{Gravity, wells};
use pulsar_scene_model::TransformValue;
use pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Placement;

use crate::build::FAR_TO_GO;

/// Something that pulls, and has ground all round.
#[derive(Clone, Copy, Debug)]
pub struct Planet {
    pub object: Entity,
    /// Metres from its middle to its ground, without hills or valleys.
    pub radius: f64,
    pub at: Placement,
    /// It moved or turned since the frame before.
    pub(crate) moved: bool,
}

impl Planet {
    /// The maps on which those who walk round it are told by to each other,
    /// whatever body they have.
    pub(crate) fn grid(&self) -> Grid {
        Grid::around(&Body::default(), 1.0, self.radius)
    }
}

#[derive(Clone, Default)]
pub struct Planets {
    gravity: Gravity,
    all: Vec<Planet>,
}

impl Planets {
    /// Those of `world` now, after `before`.
    pub(crate) fn follow(world: &World, before: &Self) -> Self {
        let mut gravity = Gravity::default();
        gravity.wells = wells(world);
        gravity.wells.retain(|well| well.radius >= 1.0);
        let mut all = Vec::with_capacity(gravity.wells.len());
        gravity.wells.retain(|well| {
            let Some(pose) = world_transform_of(world, well.object) else {
                return false;
            };
            let at = Placement {
                position: well.centre,
                rotation: rotation(&pose),
            };
            let known = before.all.iter().find(|known| known.object == well.object);
            all.push(Planet {
                object: well.object,
                radius: well.radius,
                at,
                moved: known.is_none_or(|known| known.at != at),
            });
            true
        });
        Self { gravity, all }
    }

    pub fn all(&self) -> &[Planet] {
        &self.all
    }

    /// The number of the planet that whoever is at `position` stands on, or
    /// falls to; `None` in the level.
    pub fn number_at(&self, position: DVec3) -> Option<usize> {
        if self.all.is_empty() {
            return None;
        }
        let puller = self.gravity.puller(position).map(|well| well.object);
        // In its very middle nothing pulls.
        let is_on = |planet: &Planet| match puller {
            Some(object) => planet.object == object,
            None => planet.at.position.distance(position) < planet.radius,
        };
        self.all.iter().position(is_on)
    }

    pub fn at(&self, position: DVec3) -> Option<&Planet> {
        self.all.get(self.number_at(position)?)
    }

    /// What whoever is at `position` stands on, as all bodies share it.
    pub(crate) fn ground_at(&self, position: DVec3) -> Ground {
        let Some(number) = self.number_at(position) else {
            return Ground::level();
        };
        let planet = &self.all[number];
        Ground {
            planet: Some(number as u32),
            at: planet.at,
            grid: planet.grid(),
        }
    }

    /// Which way is up for whoever stands at `position`.
    pub fn up(&self, position: DVec3) -> DVec3 {
        let planet = self.at(position);
        let up = planet.and_then(|planet| (position - planet.at.position).try_normalize());
        up.unwrap_or(DVec3::Y)
    }
}

/// Which way is up in a world, now.
pub struct Ups(Gravity);

impl Ups {
    pub fn of(world: &World) -> Self {
        Self(Gravity {
            wells: wells(world),
            ..Gravity::default()
        })
    }

    /// For whoever stands at `position`.
    pub fn at(&self, position: DVec3) -> DVec3 {
        if self.0.is_uniform() {
            return DVec3::Y;
        }
        let up = self.0.puller(position);
        up.and_then(|well| (position - well.centre).try_normalize())
            .unwrap_or(DVec3::Y)
    }
}

/// A way over the ground at `up`, `angle` radians from an odd one.
pub(crate) fn way_around(up: DVec3, angle: f64) -> DVec3 {
    let (x, z) = if up == DVec3::Y {
        (DVec3::X, DVec3::NEG_Z)
    } else {
        up.any_orthonormal_pair()
    };
    x * angle.cos() + z * angle.sin()
}

/// How an object is turned.
pub(crate) fn rotation(pose: &TransformValue) -> DQuat {
    let [x, y, z] = pose.rotation.map(|degrees| f64::from(degrees).to_radians());
    DQuat::from_euler(EulerRot::YXZ, y, x, z)
}

/// Turn `pose` to face `way`, by at most `most` degrees, standing upright
/// where up is `up`. Returns the degrees it still had to turn.
pub(crate) fn turn_to(pose: &mut TransformValue, up: DVec3, way: DVec3, most: f32) -> f32 {
    if up == DVec3::Y {
        let wanted = (-way.x).atan2(-way.z).to_degrees() as f32;
        let turn = (wanted - pose.rotation[1] + 180.0).rem_euclid(360.0) - 180.0;
        pose.rotation[1] += turn.clamp(-most, most);
        return turn;
    }
    let (upright, turn) = turned(rotation(pose), up, way, most);
    set_rotation(pose, upright);
    turn
}

pub(crate) fn set_rotation(pose: &mut TransformValue, to: DQuat) {
    let (y, x, z) = to.to_euler(EulerRot::YXZ);
    pose.rotation = [x, y, z].map(|radians| radians.to_degrees() as f32);
}

/// Upright, and turned from where `from` looks toward `way`.
fn turned(from: DQuat, up: DVec3, way: DVec3, most: f32) -> (DQuat, f32) {
    let level = |way: DVec3| way.reject_from_normalized(up).try_normalize();
    // One that looks up or down is turned by where its head points.
    let ahead = level(from * DVec3::NEG_Z).or_else(|| level(from * DVec3::Y));
    let ahead = ahead.unwrap_or_else(|| up.any_orthonormal_vector());
    let turn = level(way).map_or(0.0, |way| up.dot(ahead.cross(way)).atan2(ahead.dot(way)));
    let most = f64::from(most).to_radians();
    let ahead = DQuat::from_axis_angle(up, turn.clamp(-most, most)) * ahead;
    let upright = glam::DMat3::from_cols(ahead.cross(up), up, -ahead);
    (
        DQuat::from_mat3(&upright).normalize(),
        turn.to_degrees() as f32,
    )
}

/// What an agent walks on: the level, or a planet.
///
/// Its places are in *space* ([`npcs_nav::ball`]): in the world for the level,
/// around the middle of a planet and turning with it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ground {
    /// The planet's number.
    pub planet: Option<u32>,
    pub at: Placement,
    pub grid: Grid,
}

/// What whoever has no navmesh walks on.
pub(crate) static LEVEL: LazyLock<Ground> = LazyLock::new(Ground::level);

impl Ground {
    pub fn level() -> Self {
        Self {
            planet: None,
            at: Placement::IDENTITY,
            grid: Grid::of(&Body::default(), 1.0),
        }
    }

    #[inline]
    pub fn to_space(&self, world: DVec3) -> DVec3 {
        match self.planet {
            None => world,
            Some(_) => self.at.to_local(world),
        }
    }

    #[inline]
    pub fn to_world(&self, space: DVec3) -> DVec3 {
        match self.planet {
            None => space,
            Some(_) => self.at.to_world(space),
        }
    }

    pub fn up(&self, space: DVec3) -> DVec3 {
        self.grid.frame(space)[0]
    }

    /// `space` as much as `by` farther down.
    pub fn lowered(&self, space: DVec3, by: f64) -> DVec3 {
        if by == 0.0 {
            space
        } else {
            space - self.up(space) * by
        }
    }

    /// A way in space along the ground's x and z at `at`.
    #[inline]
    pub fn along(&self, at: DVec3, way: DVec3) -> DVec2 {
        if self.planet.is_none() {
            return DVec2::new(way.x, way.z);
        }
        let [_, x, z] = self.grid.frame(at);
        DVec2::new(x.dot(way), z.dot(way))
    }

    /// A way over the ground at `at`, in space.
    #[inline]
    pub fn across(&self, at: DVec3, way: DVec2) -> DVec3 {
        if self.planet.is_none() {
            return DVec3::new(way.x, 0.0, way.y);
        }
        let [_, x, z] = self.grid.frame(at);
        x * way.x + z * way.y
    }

    /// What is `height` over a place on the navmesh.
    #[inline]
    pub fn over(&self, place: Place, height: f64) -> DVec3 {
        self.grid.to_space(place.point + DVec3::Y * height)
    }

    /// How high it is over the ball, or in the level.
    #[inline]
    pub fn height(&self, space: DVec3) -> f64 {
        self.grid
            .ball
            .map_or(space.y, |ball| space.length() - ball.radius)
    }

    /// Whether all of the way there is too much to have ground for at once.
    #[inline]
    pub fn is_far(&self, from: DVec3, to: DVec3) -> bool {
        self.planet.is_some() && self.grid.around_to(from, to) > FAR_TO_GO
    }

    /// The pose in the world of what stood as `pose` when its ground was at
    /// `then`, and stands at `at` now, turned by at most `most` degrees to
    /// `facing`.
    pub fn put(
        &self,
        then: Placement,
        mut pose: TransformValue,
        at: DVec3,
        facing: DVec3,
        most: f32,
    ) -> TransformValue {
        let goes = facing.length() > 0.01;
        if self.planet.is_none() {
            pose.position = at.to_array();
            if goes {
                turn_to(&mut pose, DVec3::Y, facing, most);
            }
            return pose;
        }
        let before = then.rotation.inverse() * rotation(&pose);
        let facing = if goes { facing } else { DVec3::ZERO };
        let (upright, _) = turned(before, self.up(at), facing, most);
        pose.position = self.to_world(at).to_array();
        set_rotation(&mut pose, self.at.rotation * upright);
        pose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looks(pose: &TransformValue) -> [DVec3; 2] {
        [DVec3::NEG_Z, DVec3::Y].map(|way| rotation(pose) * way)
    }

    #[test]
    fn whoever_goes_round_stands_upright_and_looks_ahead() {
        let radius = 100.0;
        let ground = Ground {
            planet: Some(0),
            at: Placement {
                position: DVec3::new(500.0, 30.0, -7.0),
                rotation: DQuat::from_euler(EulerRot::XYZ, 0.4, 1.3, -0.8),
            },
            grid: Grid::around(&Body::default(), 1.0, radius),
        };
        let axis = DVec3::new(0.2, 0.9, -0.4).normalize();
        let start = axis.any_orthonormal_vector() * radius;
        let mut pose = TransformValue::default();
        for step in 0..360 {
            let turn = DQuat::from_axis_angle(axis, f64::from(step).to_radians());
            let at = turn * start;
            let way = axis.cross(at).normalize();
            pose = ground.put(ground.at, pose, at, way, 720.0);
            let [ahead, up] = looks(&pose);
            let there = ground.at.position + ground.at.rotation * at;
            assert!(there.distance(DVec3::from_array(pose.position)) < 1e-9);
            assert!(up.distance(ground.at.rotation * at.normalize()) < 1e-5);
            assert!(ahead.distance(ground.at.rotation * way) < 1e-5);
        }
    }

    #[test]
    fn one_turns_no_faster_than_it_may_and_the_shorter_way() {
        for up in [DVec3::Y, DVec3::new(1.0, -0.3, 0.2).normalize()] {
            let way = |angle: f64| way_around(up, angle);
            let mut pose = TransformValue::default();
            turn_to(&mut pose, up, way(0.0), 360.0);
            assert!(looks(&pose)[0].distance(way(0.0)) < 1e-5);
            let left = turn_to(&mut pose, up, way(2.0), 30.0);
            assert!((left.abs() - 2.0_f32.to_degrees()).abs() < 1e-3, "{left}");
            let [ahead, stands] = looks(&pose);
            assert!((ahead.angle_between(way(0.0)).to_degrees() - 30.0).abs() < 1e-3);
            assert!((ahead.angle_between(way(2.0)) - (2.0 - 30_f64.to_radians())).abs() < 1e-3);
            assert!(stands.distance(up) < 1e-5);
        }
    }

    #[test]
    fn what_stands_on_a_planet_goes_where_it_goes() {
        let mut ground = Ground {
            planet: Some(0),
            at: Placement::IDENTITY,
            grid: Grid::around(&Body::default(), 1.0, 50.0),
        };
        let at = DVec3::new(20.0, -30.0, 35.0).normalize() * 50.0;
        let way = ground.across(at, DVec2::new(0.6, 0.8));
        let pose = ground.put(ground.at, TransformValue::default(), at, way, 360.0);
        let then = std::mem::replace(
            &mut ground.at,
            Placement {
                position: DVec3::new(9.0, 8.0, 7.0),
                rotation: DQuat::from_rotation_x(1.0),
            },
        );
        let pose = ground.put(then, pose, at, DVec3::ZERO, 0.0);
        let turn = ground.at.rotation;
        let position = DVec3::from_array(pose.position);
        assert!(position.distance(ground.at.position + turn * at) < 1e-9);
        assert!(looks(&pose)[0].distance(turn * way) < 1e-5);
    }
}
