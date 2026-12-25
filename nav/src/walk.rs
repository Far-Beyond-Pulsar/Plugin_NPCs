//! Moving along the navmesh: sliding along its rim, and following a path.

use glam::{DVec2, DVec3};

use crate::mesh::{Link, Navmesh, Place, PolygonId, flat};
use crate::path::{Path, Waypoint};

/// Polygons one move may cross.
const FAR: usize = 128;
/// How far apart, in cells, two maps may have the rim where they meet.
const SEAM_CELLS: f64 = 4.0;
/// Straight lines on a ball's maps to look along one great circle.
const LEGS: usize = 64;
/// How far from an opening still counts as in it, metres.
const HAIR: f64 = 1e-4;

/// From how far away a wall counts in a crowd, metres.
pub const WALL: f64 = 3.0;

/// Polygons the search for the rim looks at.
const AROUND: usize = 24;

fn closest_on([a, b]: [DVec2; 2], at: DVec2) -> DVec2 {
    let side = b - a;
    a + side * ((at - a).dot(side) / side.length_squared().max(1e-12)).clamp(0.0, 1.0)
}

/// Whether an edge along `along` leads on through `link` at `at`.
fn leads_on(link: &Link, along: DVec2, at: DVec2) -> bool {
    let opening = link.opening.map(flat);
    let way = (opening[1] - opening[0]).normalize_or_zero();
    link.crossing.is_none()
        && way.perp_dot(along).abs() < 0.01
        && closest_on(opening, at).distance_squared(at) < HAIR * HAIR
}

/// Where a move ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    pub place: Place,
    /// The rim of the navmesh was in the way.
    pub blocked: bool,
}

impl Navmesh {
    /// Move from `from` towards `to` along the ground, sliding along the rim.
    /// `to` is on the map of `from`.
    pub fn walk(&self, from: Place, to: DVec3) -> Moved {
        self.go(from, to, true)
    }

    /// Whether the straight way from `from` to `to`, or `far` metres of it, is
    /// all ground. `to` is in space.
    pub fn is_straight(&self, from: Place, to: DVec3, far: f64) -> bool {
        let mut here = from;
        let mut gone = 0.0;
        for _ in 0..LEGS {
            let view = self.grid().view(here.point, to);
            let leg = view.to - here.point;
            let ahead = here.point + leg.clamp_length_max(far - gone);
            let moved = self.go(here, ahead, false);
            if moved.blocked {
                return false;
            }
            let end = self.carry(moved.place.polygon, flat(ahead));
            if flat(moved.place.point).distance_squared(end) >= 1e-4 {
                return false;
            }
            gone += leg.length();
            if view.whole || gone >= far {
                return true;
            }
            here = moved.place;
        }
        false
    }

    /// From the nearest rim of the navmesh to `from`, over the ground, when
    /// that is no further than `reach`.
    pub fn rim(&self, from: Place, reach: f64) -> Option<DVec2> {
        let at = flat(from.point);
        let mut seen = [from.polygon; AROUND];
        let (mut count, mut next) = (1, 0);
        let (mut least, mut nearest) = (reach * reach, None);
        while next < count {
            let polygon = seen[next];
            next += 1;
            let far = polygon.slot != from.polygon.slot && !self.is_one_map(from.polygon, polygon);
            for (edge, inside) in self.edges(polygon) {
                let here = |end| self.carry(from.polygon, end);
                let on = closest_on(if far { edge.map(here) } else { edge }, at);
                let away = on.distance_squared(at);
                if away >= least {
                    continue;
                }
                // At a tile's border part of an edge may lead on.
                let along = (edge[1] - edge[0]).normalize_or_zero();
                let open = inside.or_else(|| {
                    let on = if far { self.carry(polygon, on) } else { on };
                    let mut out = self.outside(polygon);
                    let out = out.find(|link| leads_on(link, along, on));
                    out.map(|link| link.to)
                });
                match open {
                    None => (least, nearest) = (away, Some(on)),
                    Some(to) if count < AROUND && !seen[..count].contains(&to) => {
                        seen[count] = to;
                        count += 1;
                    }
                    Some(_) => {}
                }
            }
        }
        let on = nearest?;
        let on = DVec3::new(on.x, from.point.y, on.y);
        Some(-self.grid().way(from.point, on))
    }

    /// On a ball, the nearest way through an edge of a polygon to another map,
    /// when it is near `at`.
    fn opening_near(&self, id: PolygonId, edge: [DVec2; 2], at: DVec2) -> Option<DVec2> {
        self.grid().ball?;
        let near = f64::from(self.grid().cell) * SEAM_CELLS;
        let out = self.outside(id).filter(|link| {
            let [a, b] = link.opening.map(flat);
            let is_on = |at: DVec2| closest_on(edge, at).distance_squared(at) < HAIR * HAIR;
            link.crossing.is_none() && is_on(a) && is_on(b) && !self.is_one_map(id, link.to)
        });
        let on = out.map(|link| {
            let opening = link.opening.map(flat);
            let [a, b] = opening;
            // Inside it by a hair, not on its end.
            let inside = |end: DVec2, other: DVec2| end.lerp(other, 0.01);
            closest_on([inside(a, b), inside(b, a)], at)
        });
        let nearest = on.min_by(|a, b| {
            let away = |on: &DVec2| on.distance_squared(at);
            away(a).total_cmp(&away(b))
        })?;
        let away = nearest.distance(at);
        (HAIR..near).contains(&away).then_some(nearest)
    }

    fn go(&self, from: Place, to: DVec3, slide: bool) -> Moved {
        let (mut polygon, mut at) = (from.polygon, flat(from.point));
        let mut target = flat(to);
        let (mut before, mut blocked, mut slides) = (None, false, 0);
        for _ in 0..FAR {
            // Most steps end on the polygon they start on.
            if self.is_over(polygon, target) {
                at = target;
                break;
            }
            // The edge the straight line leaves by. Tiles go round either
            // way, so the inside is told by the middle.
            let way = target - at;
            let edges = self.edges(polygon);
            let (sum, count) = (edges.clone()).fold((DVec2::ZERO, 0), |(sum, count), (edge, _)| {
                (sum + edge[0], count + 1)
            });
            if count == 0 {
                break;
            }
            let middle = sum / f64::from(count);
            let mut leaving: Option<(f64, [DVec2; 2], Option<PolygonId>)> = None;
            for ([a, b], inside) in edges {
                let mut out = (b - a).perp();
                if out.dot(middle - a) > 0.0 {
                    out = -out;
                }
                let speed = out.dot(way);
                if speed * speed <= 1e-24 * out.length_squared() || speed < 0.0 {
                    continue;
                }
                let t = (out.dot(a - at) / speed).max(0.0);
                if leaving.is_none_or(|(least, ..)| t < least) {
                    leaving = Some((t, [a, b], inside));
                }
            }
            let Some((t, [a, b], inside)) = leaving.filter(|(t, ..)| *t < 1.0) else {
                at = target;
                break;
            };
            at += way * t;
            let through = inside.or_else(|| {
                let along = (b - a).normalize_or_zero();
                let mut out = self.outside(polygon);
                let out = out.find(|link| leads_on(link, along, at));
                out.map(|link| link.to)
            });
            if let Some(to) = through.filter(|_| through != before) {
                if !self.is_one_map(polygon, to) {
                    (at, target) = (self.carry(to, at), self.carry(to, target));
                }
                before = Some(polygon);
                polygon = to;
                continue;
            }
            blocked = true;
            slides += 1;
            if !slide || slides > 3 {
                break;
            }
            // Two maps have the rim at their edge a cell or so apart: on to
            // where both have ground.
            if let Some(open) = self.opening_near(polygon, [a, b], at) {
                target = at + (open - at).clamp_length_max((target - at).length());
                at += (middle - at).normalize_or_zero() * HAIR * 0.5;
                before = None;
                continue;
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
    /// Straight there, on the map of who asked; this much of the way is left.
    Walk { to: DVec3, left: f64 },
    /// Take this crossing, from here to there in space.
    Cross { id: u64, from: DVec3, to: DVec3 },
    /// At the end.
    There,
}

/// A path being walked.
#[derive(Clone, Debug)]
pub struct Route {
    pub path: Path,
    next: usize,
    /// Where that is, in space.
    to: DVec3,
    /// The walk from `next` to the end, metres.
    rest: f64,
    /// Where it was last looked ahead from, how often it was asked since, and
    /// whether the next point was out of sight.
    looked: Option<DVec3>,
    asked: u32,
    lost: bool,
}

/// Looking ahead is most of what following a path costs, so it is done anew
/// only this many metres or questions later.
const LOOK_EVERY: f64 = 0.5;
const LOOK_AFTER: u32 = 16;
/// Metres ahead that must be in sight, and from how far a corner is rounded.
const IN_SIGHT: f64 = 20.0;

impl Route {
    pub fn new(path: Path) -> Self {
        let mut route = Self {
            path,
            next: 0,
            to: DVec3::NAN,
            rest: 0.0,
            looked: None,
            asked: 0,
            lost: false,
        };
        route.go_to(1);
        route
    }

    fn go_to(&mut self, next: usize) {
        self.next = next;
        let points = self.path.points.get(next..).unwrap_or_default();
        self.to = points.first().map_or(DVec3::NAN, |point| point.point);
        self.rest = points.first().map_or(0.0, |point| point.left);
    }

    /// What is next from `here`, being within `close` metres of a point
    /// counting as there.
    pub fn onward(&mut self, mesh: &Navmesh, here: Place, close: f64) -> Onward {
        self.asked += 1;
        let far = |looked: DVec3| looked.distance_squared(here.point) > LOOK_EVERY * LOOK_EVERY;
        let look = self.asked > LOOK_AFTER || self.looked.is_none_or(far);
        let grid = mesh.grid();
        if !look && self.to.is_finite() {
            let view = grid.view(here.point, self.to);
            if view.aside > close {
                return Onward::Walk {
                    to: view.to,
                    left: view.aside + self.rest,
                };
            }
        }
        while let Some(point) = self.path.points.get(self.next).copied() {
            let after = self.path.points.get(self.next + 1).copied();
            let away = grid.view(here.point, point.point).aside;
            // Round a corner as soon as what is behind it is in sight:
            // whoever was pushed aside need not go back to the corner.
            let rounds = |after: Waypoint| {
                look && away < IN_SIGHT
                    && point.crossing.is_none()
                    && mesh.is_straight(here, after.point, f64::INFINITY)
            };
            if away > close && !after.is_some_and(rounds) {
                break;
            }
            if let (Some(id), Some(after)) = (point.crossing, after) {
                return Onward::Cross {
                    id,
                    from: point.point,
                    to: after.point,
                };
            }
            self.go_to(self.next + 1);
        }
        let points = &self.path.points;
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
        let Some(to) = points.get(self.next).map(|point| point.point) else {
            return Onward::There;
        };
        let view = grid.view(here.point, to);
        if look {
            (self.looked, self.asked) = (Some(here.point), 0);
            self.lost = !mesh.is_straight(here, to, IN_SIGHT);
        }
        Onward::Walk {
            to: view.to,
            left: view.aside + self.rest,
        }
    }

    /// The crossing [`Onward::Cross`] named was taken.
    pub fn crossed(&mut self) {
        let starts = self.next == 1 && self.path.points[0].crossing.is_some();
        self.go_to(self.next + if starts { 1 } else { 2 });
        (self.looked, self.lost) = (None, false);
    }

    /// Whether the way on was out of sight when it last looked: pushed off
    /// the path, or the ground changed.
    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Whether ground it crosses was built again since it was found, or a
    /// crossing is gone.
    pub fn is_stale(&self, mesh: &Navmesh) -> bool {
        let points = &self.path.points;
        let mut crossings = points.iter().filter_map(|point| point.crossing);
        !self.path.over.iter().all(|&polygon| mesh.is_valid(polygon))
            || !crossings.all(|id| mesh.has_crossing(id))
    }

    /// The points still to come, in space.
    pub fn ahead(&self) -> impl Iterator<Item = DVec3> + '_ {
        self.path
            .points
            .iter()
            .skip(self.next)
            .map(|waypoint| waypoint.point)
    }
}
