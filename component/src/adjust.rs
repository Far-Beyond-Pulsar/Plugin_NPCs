//! Changing what an NPC senses and where its route leads by dragging them on
//! the level: what a drag from one place to another takes hold of, and what it
//! makes of it. Whoever drags writes the change, as an edit that can be undone.

use glam::DVec3;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};

use crate::planets::Ups;
use crate::route::{PatrolRouteComponent, RoutePoint};
use crate::senses::SensesComponent;

/// A point of a route is taken this near, metres.
const NEAR_POINT: f64 = 0.6;
/// A range's circle is taken this near, metres, and further off for a large
/// one: this part of it.
const NEAR_RING: f64 = 0.5;
const NEAR_RING_PART: f64 = 0.03;
/// As far as the properties of senses go, metres.
const FARTHEST: f64 = 1000.0;

/// The new value of one property of one component.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Points(Vec<RoutePoint>),
    Sight(f32),
    Hearing(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub object: Entity,
    /// Its place in the object's list of components.
    pub component: usize,
    pub value: Value,
}

/// What dragging from `from` to `to` changes of what `objects` are set to:
/// a point of a route first, else how far one sees or hears. `None` where
/// nothing is taken hold of.
pub fn drag(world: &World, objects: &[Entity], from: DVec3, to: DVec3) -> Option<Change> {
    let ups = Ups::of(world);
    let mut point: Option<(f64, Change)> = None;
    let mut ring: Option<(f64, Change)> = None;
    for &object in objects {
        let Some(matrix) = world_matrix_of(world, object) else {
            continue;
        };
        let here = matrix.w_axis.truncate();
        let up = ups.at(here);
        // Over the ground, whatever the height.
        let flat = |at: DVec3| (at - here).reject_from_normalized(up).length();
        for (component, instance) in attachments::instances(world, object)
            .into_iter()
            .enumerate()
        {
            if !attachments::is_enabled(world, instance) {
                continue;
            }
            if let Some(route) = world.get::<PatrolRouteComponent>(instance) {
                let places = route.points.iter().map(|point| {
                    matrix.transform_point3(DVec3::from_array(point.position.map(f64::from)))
                });
                let off = places.map(|at| (at - from).reject_from_normalized(up).length());
                let nearest = off.enumerate().min_by(|a, b| a.1.total_cmp(&b.1));
                let taken = nearest.filter(|&(_, off)| off <= NEAR_POINT);
                if let Some((index, off)) = taken
                    && point.as_ref().is_none_or(|(known, _)| off < *known)
                {
                    let mut points = route.points.clone();
                    let local = matrix.inverse().transform_point3(to);
                    points[index].position = local.as_vec3().to_array();
                    let value = Value::Points(points);
                    point = Some((
                        off,
                        Change {
                            object,
                            component,
                            value,
                        },
                    ));
                }
            }
            if let Some(senses) = world.get::<SensesComponent>(instance) {
                let now = (flat(to).min(FARTHEST) * 10.0).round() as f32 / 10.0;
                let ranges = [
                    (senses.sight, Value::Sight(now)),
                    (senses.hearing, Value::Hearing(now)),
                ];
                for (range, value) in ranges {
                    let range = f64::from(range);
                    let off = (flat(from) - range).abs();
                    if off <= NEAR_RING.max(range * NEAR_RING_PART)
                        && ring.as_ref().is_none_or(|(known, _)| off < *known)
                    {
                        ring = Some((
                            off,
                            Change {
                                object,
                                component,
                                value,
                            },
                        ));
                    }
                }
            }
        }
    }
    point.or(ring).map(|(_, change)| change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_scene_model::attachments::NewInstance;
    use pulsar_scene_model::{Transform, TransformValue};

    #[test]
    fn a_drag_takes_a_route_point_or_a_range() {
        let mut world = World::new();
        let object = world.spawn();
        let place = TransformValue {
            position: [10.0, 0.0, 0.0],
            ..TransformValue::default()
        };
        world.insert(object, Transform::new(place));
        let add = |world: &mut World| {
            attachments::spawn_instance(world, object, NewInstance::new("test")).unwrap()
        };
        let senses = add(&mut world);
        world.insert(senses, SensesComponent::default());
        let route = add(&mut world);
        let points = vec![
            RoutePoint {
                position: [2.0, 0.0, 0.0],
                wait: 1.0,
            },
            RoutePoint::default(),
        ];
        world.insert(
            route,
            PatrolRouteComponent {
                points,
                ..PatrolRouteComponent::default()
            },
        );
        let at = |x: f64, z: f64| DVec3::new(x, 0.0, z);
        let change = drag(&world, &[object], at(12.1, 0.0), at(13.0, 4.0)).unwrap();
        assert_eq!(change.component, 1);
        let Value::Points(points) = change.value else {
            panic!("{change:?}");
        };
        assert_eq!(points[0].position, [3.0, 0.0, 4.0]);
        assert_eq!(points[0].wait, 1.0);

        let hearing = f64::from(SensesComponent::default().hearing);
        let change = drag(&world, &[object], at(10.0, hearing), at(10.0, 22.0)).unwrap();
        assert_eq!((change.component, change.value), (0, Value::Hearing(22.0)));
        assert_eq!(drag(&world, &[object], at(14.0, 4.0), at(0.0, 0.0)), None);
    }
}
