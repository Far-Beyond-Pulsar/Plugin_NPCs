//! A patrol: points an NPC walks one after the other.

use engine_class_derive::{engine_class, world_component};
use pulsar_reflection::{ReflectError, ReflectResult, Reflectable, pulsar_type};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

pub const PATROL_ROUTE_CLASS_NAME: &str = "PatrolRouteComponent";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutePoint {
    /// In the route's object's space.
    pub position: [f32; 3],
    /// Seconds to stand there.
    pub wait: f32,
}

fn write_point(point: &RoutePoint) -> ReflectResult<Json> {
    serde_json::to_value(point)
        .map_err(|error| ReflectError::SerializationFailed(error.to_string()))
}

fn read_point(json: Json) -> ReflectResult<RoutePoint> {
    serde_json::from_value(json)
        .map_err(|error| ReflectError::DeserializationFailed(error.to_string()))
}

#[pulsar_type(serialize_json_with = write_point, deserialize_json_with = read_point)]
pub type RegisteredRoutePoint = RoutePoint;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum RouteEnd {
    /// From the last point to the first.
    #[default]
    Loop,
    /// Back the way it came.
    BackAndForth,
    Stop,
}

/// The points of a patrol, for the Follow Route task.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct PatrolRouteComponent {
    #[property]
    pub points: Vec<RoutePoint>,
    /// What comes after the last point.
    #[property]
    pub at_the_end: RouteEnd,
}

#[world_component]
impl PatrolRouteComponent {}

impl PatrolRouteComponent {
    /// The point after `index`, going forwards or back; nothing at the end.
    pub fn after(&self, index: usize, back: &mut bool) -> Option<usize> {
        let count = self.points.len();
        match self.at_the_end {
            RouteEnd::Loop if count > 0 => Some((index + 1) % count),
            RouteEnd::BackAndForth if count > 1 => {
                if index + 1 >= count {
                    *back = true;
                } else if index == 0 {
                    *back = false;
                }
                Some(if *back {
                    index.min(count - 1) - 1
                } else {
                    index + 1
                })
            }
            _ => (index + 1 < count).then_some(index + 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walked(at_the_end: RouteEnd, points: usize) -> Vec<usize> {
        let route = PatrolRouteComponent {
            points: vec![RoutePoint::default(); points],
            at_the_end,
        };
        let (mut at, mut back, mut seen) = (0, false, vec![0]);
        while let Some(next) = route.after(at, &mut back).filter(|_| seen.len() < 7) {
            at = next;
            seen.push(at);
        }
        seen
    }

    #[test]
    fn a_route_goes_on_the_way_it_says() {
        assert_eq!(walked(RouteEnd::Loop, 3), [0, 1, 2, 0, 1, 2, 0]);
        assert_eq!(walked(RouteEnd::BackAndForth, 3), [0, 1, 2, 1, 0, 1, 2]);
        assert_eq!(walked(RouteEnd::Stop, 3), [0, 1, 2]);
        assert_eq!(walked(RouteEnd::BackAndForth, 1), [0]);
    }
}
