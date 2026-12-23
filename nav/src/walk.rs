//! Moving along the navmesh: sliding along its rim, and following a path.

use glam::{DVec2, DVec3};

use crate::mesh::{Navmesh, Place, flat};
use crate::path::Path;

/// Polygons one move may cross.
const FAR: usize = 128;
/// How far from an opening still counts as in it, metres.
const HAIR: f64 = 1e-4;

/// Where a move ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    pub place: Place,
    /// The rim of the navmesh was in the way.
    pub blocked: bool,
}

impl Navmesh {
    /// Move from `from` towards `to` along the ground, sliding along the rim.
    pub fn walk(&self, from: Place, to: DVec3) -> Moved {
        self.go(from, to, true)
    }

    /// Whether the straight way from `from` to `to` is all ground.
    pub fn is_straight(&self, from: Place, to: DVec3) -> bool {
        let moved = self.go(from, to, false);
        !moved.blocked && flat(moved.place.point).distance_squared(flat(to)) < 1e-4
    }

    fn go(&self, from: Place, to: DVec3, slide: bool) -> Moved {
        let (mut polygon, mut at) = (from.polygon, flat(from.point));
        let mut target = flat(to);
        let (mut before, mut blocked, mut slides) = (None, false, 0);
        for _ in 0..FAR {
            let Some(corners) = self.outline(polygon) else {
                break;
            };
            let way = target - at;
            // The edge the straight line leaves by. Tiles go round either
            // way, so the inside is told by the middle.
            let middle = corners.iter().sum::<DVec2>() / corners.len() as f64;
            let leaving = (0..corners.len())
                .filter_map(|i| {
                    let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
                    let mut out = (b - a).perp().normalize_or_zero();
                    if out.dot(middle - a) > 0.0 {
                        out = -out;
                    }
                    let speed = out.dot(way);
                    (speed > 1e-12).then(|| ((out.dot(a - at) / speed).max(0.0), a, b))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((t, a, b)) = leaving.filter(|(t, ..)| *t < 1.0) else {
                at = target;
                break;
            };
            at += way * t;
            let through = self
                .links(polygon)
                .filter(|link| link.crossing.is_none() && Some(link.to) != before)
                .find(|link| {
                    let [c, d] = link.opening.map(flat);
                    let side = d - c;
                    let on = c + side
                        * ((at - c).dot(side) / side.length_squared().max(1e-12)).clamp(0.0, 1.0);
                    on.distance_squared(at) < HAIR * HAIR
                        && side
                            .normalize_or_zero()
                            .perp_dot((b - a).normalize_or_zero())
                            .abs()
                            < 0.01
                });
            if let Some(link) = through {
                before = Some(polygon);
                polygon = link.to;
                continue;
            }
            blocked = true;
            slides += 1;
            if !slide || slides > 3 {
                break;
            }
            // On along the edge, as far as the rest of the way leads there.
            let side = (b - a).normalize_or_zero();
            let along = side * (target - at).dot(side);
            if along.length_squared() < 1e-10 {
                break;
            }
            let end = if along.dot(side) > 0.0 { b } else { a };
            // Not past the corner: the next edge has its own say.
            target = at + along.clamp_length_max(at.distance(end) + HAIR);
            // A hair inside, not to leave by this edge again.
            at += (middle - at).normalize_or_zero() * HAIR * 0.5;
            target += (middle - target).normalize_or_zero() * HAIR * 0.5;
            before = None;
        }
        let point = self.on_polygon(polygon, at).unwrap_or(from.point);
        Moved {
            place: Place { polygon, point },
            blocked,
        }
    }
}

/// What to do now to follow a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Onward {
    /// Straight there; this much of the way is left.
    Walk { to: DVec3, left: f64 },
    /// Take this crossing, from here to there.
    Cross { id: u64, from: DVec3, to: DVec3 },
    /// At the end.
    There,
}

/// A path being walked.
#[derive(Clone, Debug)]
pub struct Route {
    pub path: Path,
    next: usize,
}

impl Route {
    pub fn new(path: Path) -> Self {
        Self { path, next: 1 }
    }

    /// What is next from `here`, being within `close` metres of a point
    /// counting as there.
    pub fn onward(&mut self, mesh: &Navmesh, here: Place, close: f64) -> Onward {
        let points = &self.path.points;
        while let Some(point) = points.get(self.next) {
            let last = self.next + 1 == points.len();
            let near = flat(point.point).distance(flat(here.point)) <= close;
            // Round a corner as soon as what is behind it is in sight:
            // whoever was pushed aside need not go back to the corner.
            let onward = near
                || (!last
                    && point.crossing.is_none()
                    && mesh.is_straight(here, points[self.next + 1].point));
            if !onward {
                break;
            }
            if let Some(id) = point.crossing.filter(|_| !last) {
                return Onward::Cross {
                    id,
                    from: point.point,
                    to: points[self.next + 1].point,
                };
            }
            self.next += 1;
        }
        // A crossing may start the path.
        if self.next == 1 && points.len() > 1 {
            if let Some(id) = points[0].crossing {
                return Onward::Cross {
                    id,
                    from: points[0].point,
                    to: points[1].point,
                };
            }
        }
        let Some(point) = points.get(self.next) else {
            return Onward::There;
        };
        let rest: f64 = points[self.next..]
            .windows(2)
            .map(|pair| pair[0].point.distance(pair[1].point))
            .sum();
        Onward::Walk {
            to: point.point,
            left: here.point.distance(point.point) + rest,
        }
    }

    /// The crossing [`Onward::Cross`] named was taken.
    pub fn crossed(&mut self) {
        self.next = if self.next == 1 && self.path.points[0].crossing.is_some() {
            2
        } else {
            self.next + 2
        };
    }

    /// Whether the way on is out of sight: pushed off the path, or the ground
    /// changed.
    pub fn is_lost(&self, mesh: &Navmesh, here: Place) -> bool {
        self.path
            .points
            .get(self.next)
            .is_some_and(|point| !mesh.is_straight(here, point.point))
    }

    /// Whether ground it crosses was built again since it was found, or a
    /// crossing is gone.
    pub fn is_stale(&self, mesh: &Navmesh) -> bool {
        let points = &self.path.points;
        let mut crossings = points.iter().filter_map(|point| point.crossing);
        !self.path.over.iter().all(|&polygon| mesh.is_valid(polygon))
            || !crossings.all(|id| mesh.has_crossing(id))
    }

    pub fn ahead(&self) -> impl Iterator<Item = DVec3> + '_ {
        self.path
            .points
            .iter()
            .skip(self.next)
            .map(|waypoint| waypoint.point)
    }
}
