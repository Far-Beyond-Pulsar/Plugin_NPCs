//! How far under a swimmer the bed is.
//!
//! The navmesh has only the surface where one swims, and a surface that falls
//! is ahead of the navmesh, by seconds where the water moves. Whoever follows
//! it down has to stop where the ground is.

use std::sync::Arc;

use glam::DVec3;
use physics_api::world::{self as physics, Filter, Physics};
use pulsar_scene_model::components::Parent;
use pulsar_scene_model::hierarchy_transform::MAX_DEPTH;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{Placement, SolidSource};

use super::WAVES;

/// Metres that a swimmer may have got on, and seconds that may have passed,
/// until the bed is looked for again.
const NEAR: f64 = 0.25;
const KEPT: f64 = 1.0;
/// Metres over the feet where it is looked for from: the navmesh may have them
/// a little under it.
const OVER: f64 = 0.5;

/// The bed as it was found last.
#[derive(Clone, Copy)]
pub(super) struct Bed {
    /// Of the feet it was looked for from, in the world.
    from: DVec3,
    /// Metres down to it, without end where none was found.
    down: f64,
    /// Metres down that were looked at.
    looked: f64,
    left: f64,
}

/// All that a bed can be of.
pub(super) struct Beds<'w> {
    world: &'w World,
    grounds: Vec<(Placement, Arc<dyn SolidSource>)>,
    physics: Option<&'w dyn Physics>,
}

impl<'w> Beds<'w> {
    pub fn of(world: &'w World) -> Self {
        let grounds = pulsar_solids::sources(world).into_iter();
        let grounds = grounds.filter_map(|(_, placed)| {
            let frame = placed.source.frame()?;
            Some((frame, placed.source))
        });
        Self {
            world,
            grounds: grounds.collect(),
            physics: physics::of(world),
        }
    }

    /// Whether `object` is the swimmer or a part of it, a body with a collider.
    fn is_of(&self, swimmer: Entity, object: Option<Entity>) -> bool {
        let parent = |of: &Entity| self.world.get::<Parent>(*of).map(|parent| parent.0);
        let mut up = std::iter::successors(object, parent).take(MAX_DEPTH);
        up.any(|above| above == swimmer)
    }

    /// Metres from `feet` to the bed along `down`, of length 1, and `most` where it
    /// is no nearer than that. `known` is what was found for the same swimmer before.
    pub fn under(
        &self,
        known: &mut Option<Bed>,
        swimmer: Entity,
        [feet, down]: [DVec3; 2],
        most: f64,
        seconds: f64,
    ) -> f64 {
        if let Some(bed) = known {
            bed.left -= seconds;
            let moved = feet - bed.from;
            let lower = moved.dot(down);
            let is_known = bed.down.is_finite() || lower + most <= bed.looked;
            if bed.left > 0.0 && is_known && (moved - down * lower).length_squared() < NEAR * NEAR {
                return (bed.down - lower).clamp(0.0, most);
            }
        }
        // Farther than asked, for a surface that goes on falling.
        let looked = WAVES.max(most * 1.5) + NEAR;
        let length = OVER + looked;
        let ray = pulsar_solids::Ray {
            from: feet - down * OVER,
            way: down,
            reach: length,
        };
        let grounds = self.grounds.iter().filter_map(|(frame, source)| {
            let met = source.raycast(&ray.seen_from(frame))?;
            Some(met.distance)
        });
        let solids = self.physics.and_then(|physics| {
            let ray = physics::Ray::new(ray.from, down.as_vec3(), length as f32);
            let all = physics.raycast_all(&ray, &Filter::default());
            let beds = all.iter().filter(|hit| !self.is_of(swimmer, hit.object));
            let far = beds.map(|hit| f64::from(hit.distance));
            far.min_by(f64::total_cmp)
        });
        let far = grounds.chain(solids).fold(f64::INFINITY, f64::min) - OVER;
        *known = Some(Bed {
            from: feet,
            down: far,
            looked,
            left: KEPT,
        });
        far.clamp(0.0, most)
    }
}
