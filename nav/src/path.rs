//! Searches: the cheapest way across the polygons, then the shortest line
//! through them.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

use glam::DVec3;

use crate::body::Grid;
use crate::mesh::{Navmesh, Place, PolygonId, flat};
use crate::ways::Ways;

/// What each kind of ground costs, by its number: 1 is plain, 4 is worth a
/// detour four times as long, infinity is never walked on.
#[derive(Clone, Debug, PartialEq)]
pub struct Costs(pub Vec<f32>);

impl Default for Costs {
    fn default() -> Self {
        Self(vec![1.0])
    }
}

impl Costs {
    pub(crate) fn of(&self, ground: u8) -> f64 {
        f64::from(
            self.0
                .get(usize::from(ground))
                .copied()
                .unwrap_or(1.0)
                .max(0.01),
        )
    }

    pub(crate) fn least(&self) -> f64 {
        self.0
            .iter()
            .map(|&cost| f64::from(cost.max(0.01)))
            .fold(1.0, f64::min)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    /// In space ([`crate::ball`]).
    pub point: DVec3,
    /// From here to the next point, by this crossing instead of walking.
    pub crossing: Option<u64>,
    /// Metres from here to the end of the path.
    pub left: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// From the start to the end, both included.
    pub points: Vec<Waypoint>,
    /// It ends as close to the goal as can be reached, not at it.
    pub partial: bool,
    /// Metres walked; crossings are not counted.
    pub length: f64,
    /// Ground it crosses, some of every tile.
    pub over: Vec<PolygonId>,
}

impl Path {
    /// How long it takes at `speed` metres a second: what is walked, and each
    /// crossing from where it starts to where it lands, as an agent takes it.
    /// Getting up to speed and braking are not counted.
    pub fn seconds(&self, speed: f64) -> f64 {
        self.seconds_with(speed, |_| None)
    }

    /// The same where `takes` says how long a crossing lasts, by its id, for
    /// those that have a time of their own.
    pub fn seconds_with(&self, speed: f64, takes: impl Fn(u64) -> Option<f64>) -> f64 {
        let speed = speed.max(0.01);
        let crossed: f64 = self
            .points
            .windows(2)
            .filter_map(|pair| {
                let id = pair[0].crossing?;
                let walked = pair[0].point.distance(pair[1].point) / speed;
                Some(takes(id).unwrap_or(walked))
            })
            .sum();
        self.length / speed + crossed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PathProblem {
    #[error("the start is not on walkable ground")]
    StartOffMesh,
    #[error("the goal is not on walkable ground")]
    GoalOffMesh,
    #[error("the navmesh changed during the search")]
    Changed,
}

/// A way out of a polygon: which, its two ends (where a crossing starts and
/// lands) in space, and the crossing it is.
pub(crate) type Opening = (PolygonId, [DVec3; 2], Option<u64>);

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Estimate(pub f64);

impl Eq for Estimate {}

impl PartialOrd for Estimate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Estimate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Hashes the few numbers a polygon is, fast. Nobody chooses them
/// to collide.
#[derive(Default)]
pub(crate) struct Quick(u64);

impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(byte.into());
        }
    }

    fn write_u16(&mut self, number: u16) {
        self.write_u64(number.into());
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(number.into());
    }

    fn write_u64(&mut self, number: u64) {
        self.0 = (self.0.rotate_left(5) ^ number).wrapping_mul(0x517C_C1B7_2722_0A95);
    }

    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

/// How much more what is left counts than what is behind, so a long search
/// heads for the goal. A way may be this much dearer than the cheapest; over
/// 0.6 to 1 km of hills, woods and houses it was 0.7% longer on average and
/// 2.5% at most, found in a tenth of the time.
const EAGER: f64 = 0.1;
/// From how far to how far, metres, a search grows that eager.
const NEAR_AND_FAR: [f64; 2] = [50.0, 200.0];

struct Reached {
    cost: f64,
    /// In space.
    at: DVec3,
    from: Option<Opening>,
    closed: bool,
}

/// A search that can stop and go on, so a long one is spread over frames. It
/// goes on when the ground changes, and only fails when its own way changed.
pub struct Search {
    start: Place,
    goal: Place,
    /// The two in space.
    ends: [DVec3; 2],
    grid: Grid,
    /// There is no way to the goal asked for: this one is as near as it gets.
    partial: bool,
    /// What a metre still to go counts for.
    ahead: f64,
    reached: HashMap<PolygonId, Reached, BuildHasherDefault<Quick>>,
    open: BinaryHeap<Reverse<(Estimate, PolygonId)>>,
    /// Where the way it found ends, or meets one that was known.
    last: Option<PolygonId>,
}

impl Search {
    /// `reach` metres sideways and `rise` up or down is how far the two ends
    /// may be from the ground. Both are in space.
    pub fn new(
        mesh: &Navmesh,
        from: DVec3,
        to: DVec3,
        reach: f64,
        rise: f64,
    ) -> Result<Self, PathProblem> {
        let start = mesh
            .nearest(mesh.grid().to_map(from), reach, rise)
            .ok_or(PathProblem::StartOffMesh)?;
        let goal = mesh
            .nearest(mesh.grid().to_map(to), reach, rise)
            .ok_or(PathProblem::GoalOffMesh)?;
        Ok(Self::between(mesh, start, goal))
    }

    pub fn between(mesh: &Navmesh, start: Place, goal: Place) -> Self {
        let instead = mesh.instead_of(goal, start);
        let goal = instead.unwrap_or(goal);
        let [near, far] = NEAR_AND_FAR;
        let grid = mesh.grid();
        let ends = [start, goal].map(|end| grid.to_space(end.point));
        let apart = grid.distance(ends[0], ends[1]);
        let eager = 1.0 + EAGER * ((apart - near) / (far - near)).clamp(0.0, 1.0);
        let first = Reached {
            cost: 0.0,
            at: ends[0],
            from: None,
            closed: false,
        };
        Self {
            start,
            goal,
            ends,
            grid: *grid,
            partial: instead.is_some(),
            ahead: mesh.costs().least() * eager,
            reached: [(start.polygon, first)].into_iter().collect(),
            open: BinaryHeap::from([Reverse((Estimate(0.0), start.polygon))]),
            last: None,
        }
    }

    /// The polygon it is looking for a way to. Searches with the same one can
    /// share their ways.
    pub fn goal(&self) -> PolygonId {
        self.goal.polygon
    }

    /// Look at up to `polygons` more; `None` while there is more to do.
    pub fn step(&mut self, mesh: &Navmesh, polygons: usize) -> Option<Result<Path, PathProblem>> {
        self.step_with(mesh, &Ways::default(), polygons)
    }

    /// The same, joining one of the `ways` to its goal where it meets one.
    pub fn step_with(
        &mut self,
        mesh: &Navmesh,
        ways: &Ways,
        polygons: usize,
    ) -> Option<Result<Path, PathProblem>> {
        if !mesh.is_valid(self.goal.polygon) {
            return Some(Err(PathProblem::Changed));
        }
        for _ in 0..polygons {
            let Some(Reverse((_, id))) = self.open.pop() else {
                return Some(self.line(mesh, ways, self.closest(mesh)));
            };
            if id == self.goal.polygon || ways.from(id).is_some() {
                self.last = Some(id);
                return Some(self.line(mesh, ways, id));
            }
            self.look(mesh, ways, id);
        }
        None
    }

    fn look(&mut self, mesh: &Navmesh, ways: &Ways, id: PolygonId) {
        let Some(here) = self.reached.get_mut(&id).filter(|r| !r.closed) else {
            return;
        };
        here.closed = true;
        let (cost, at) = (here.cost, here.at);
        let came_from = here.from.map(|(from, ..)| from);
        let costs = mesh.costs();
        let worth = |id| costs.of(mesh.ground(id).unwrap_or_default());
        let ground = worth(id);
        let (grid, goal) = (mesh.grid(), self.ends[1]);
        for link in mesh.links(id) {
            let entered = worth(link.to);
            if Some(link.to) == came_from && link.crossing.is_none() || entered.is_infinite() {
                continue;
            }
            let opening = if grid.ball.is_none() {
                link.opening
            } else {
                link.opening.map(|end| grid.to_space(end))
            };
            let (next, spent) = match link.crossing {
                Some((_, worth)) => (
                    opening[1],
                    grid.distance(at, opening[0]) * ground + f64::from(worth.max(0.0)),
                ),
                None => {
                    let through = grid.toward(opening, at, goal);
                    (through, grid.distance(at, through) * ground)
                }
            };
            let mut total = cost + spent;
            let away = grid.distance(next, goal);
            let mut left = away * self.ahead;
            if link.to == self.goal.polygon {
                total += away * entered;
                left = 0.0;
            } else if let Some(onward) = ways.from(link.to) {
                left = (grid.distance(next, onward.at) * entered + onward.left) / (1.0 + EAGER);
            }
            let known = self.reached.get(&link.to);
            if known.is_some_and(|known| known.closed || known.cost <= total) {
                continue;
            }
            let crossing = link.crossing.map(|(crossing, _)| crossing);
            self.reached.insert(
                link.to,
                Reached {
                    cost: total,
                    at: next,
                    from: Some((id, opening, crossing)),
                    closed: false,
                },
            );
            self.open.push(Reverse((Estimate(total + left), link.to)));
        }
    }

    /// Search to the end.
    pub fn finish(mut self, mesh: &Navmesh) -> Result<Path, PathProblem> {
        loop {
            if let Some(done) = self.step(mesh, 4096) {
                return done;
            }
        }
    }

    /// Of all that was reached, the polygon that comes nearest the goal.
    fn closest(&self, mesh: &Navmesh) -> PolygonId {
        let away = |&id: &PolygonId| {
            let point = mesh.nearest_on(id, self.ends[1]);
            point.map_or(f64::MAX, |point| point.distance_squared(self.ends[1]))
        };
        let reached = self.reached.keys().map(|id| (away(id), *id));
        reached
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map_or(self.start.polygon, |(_, id)| id)
    }

    /// Where the way it found ends or joins one of `ways`, and what the whole
    /// of it costs. `None` when that way is not among them any more.
    pub(crate) fn end(&self, ways: &Ways) -> Option<(PolygonId, f64)> {
        let last = self.last?;
        let reached = self.reached.get(&last)?;
        let left = match ways.from(last) {
            Some(onward) => self.grid.distance(reached.at, onward.at) + onward.left,
            None if last == self.goal.polygon => 0.0,
            None => return None,
        };
        Some((last, reached.cost + left))
    }

    /// The way into `polygon`: the opening, where the polygon it is in was
    /// entered, and what is left from there when the whole way costs `whole`.
    pub(crate) fn before(&self, polygon: PolygonId, whole: f64) -> Option<(Opening, DVec3, f64)> {
        let out = self.reached.get(&polygon)?.from?;
        let reached = self.reached.get(&out.0)?;
        Some((out, reached.at, whole - reached.cost))
    }

    /// The shortest line through the polygons that lead to `last`, and on from
    /// there.
    fn line(&self, mesh: &Navmesh, ways: &Ways, last: PolygonId) -> Result<Path, PathProblem> {
        let from = |id: &PolygonId| self.reached.get(id).and_then(|reached| reached.from);
        let mut openings: Vec<Opening> =
            std::iter::successors(from(&last), |(id, ..)| from(id)).collect();
        openings.reverse();
        openings.extend(ways.openings(last));
        let there = self.last.is_some();
        let mut over: Vec<PolygonId> = openings.iter().map(|(from, ..)| *from).collect();
        over.push(if there { self.goal.polygon } else { last });
        let gone = |&(_, _, crossing): &Opening| crossing.is_some_and(|id| !mesh.has_crossing(id));
        if !over.iter().all(|&polygon| mesh.is_valid(polygon)) || openings.iter().any(gone) {
            return Err(PathProblem::Changed);
        }
        over.dedup_by_key(|polygon| polygon.slot);
        // Without a way there, as near as the ground leads.
        let nearest = || mesh.nearest_on(last, self.ends[1]);
        let end = if there {
            self.ends[1]
        } else {
            nearest().unwrap_or(self.reached[&last].at)
        };
        let points = string(mesh, self.ends[0], &openings, end);
        let walked = points.windows(2).filter(|pair| pair[0].crossing.is_none());
        Ok(Path {
            length: walked
                .map(|pair| mesh.grid().distance(pair[0].point, pair[1].point))
                .sum(),
            points,
            partial: self.partial || !there,
            over,
        })
    }
}

/// The shortest line from `start` through `openings` to `end`.
fn string(mesh: &Navmesh, start: DVec3, openings: &[Opening], end: DVec3) -> Vec<Waypoint> {
    let grid = mesh.grid();
    let mut points = vec![Waypoint {
        point: start,
        crossing: None,
        left: 0.0,
    }];
    let mut walk = Vec::new();
    for &(from, [a, b], crossing) in openings {
        if let Some(id) = crossing {
            pull(grid, &mut points, &walk, a);
            walk.clear();
            if let Some(start) = points.last_mut() {
                start.crossing = Some(id);
            }
            points.push(Waypoint {
                point: b,
                crossing: None,
                left: 0.0,
            });
            continue;
        }
        // Left and right as seen from inside the polygon being left.
        let inside = mesh.centre(from).map_or(a, |centre| grid.to_space(centre));
        let turn = grid.turn(inside, a, b);
        walk.push(if turn > 0.0 { [b, a] } else { [a, b] });
    }
    pull(grid, &mut points, &walk, end);
    let mut next: Option<(DVec3, f64)> = None;
    for point in points.iter_mut().rev() {
        point.left = next.map_or(0.0, |(at, left)| left + grid.distance(point.point, at));
        next = Some((point.point, point.left));
    }
    points
}

/// Pull a string through `openings` (left end, right end) from the last of
/// `points` to `end`, and add its corners.
fn pull(grid: &Grid, points: &mut Vec<Waypoint>, openings: &[[DVec3; 2]], end: DVec3) {
    let Some(first) = points.last().map(|waypoint| waypoint.point) else {
        return;
    };
    let gate = |i: usize| openings.get(i).copied().unwrap_or([end, end]);
    let turn = |apex, a, b| grid.turn(apex, a, b);
    let same = |a: DVec3, b: DVec3| match grid.ball {
        None => flat(a).distance_squared(flat(b)) < 1e-8,
        Some(_) => a.distance_squared(b) < 1e-8,
    };
    let mut add = |point: DVec3| {
        if points.last().is_none_or(|last| !same(last.point, point)) {
            points.push(Waypoint {
                point,
                crossing: None,
                left: 0.0,
            });
        }
    };
    let (mut apex, mut left, mut right) = (first, first, first);
    let (mut left_at, mut right_at) = (0, 0);
    let mut i = 0;
    while i <= openings.len() {
        let [new_left, new_right] = gate(i);
        // Tighten the right side, unless it crosses the left: then the left
        // corner is on the line.
        if turn(apex, right, new_right) >= 0.0 {
            if same(apex, right) || turn(apex, left, new_right) < 0.0 {
                (right, right_at) = (new_right, i);
            } else {
                add(left);
                (apex, right) = (left, left);
                i = left_at + 1;
                right_at = left_at;
                continue;
            }
        }
        if turn(apex, left, new_left) <= 0.0 {
            if same(apex, left) || turn(apex, right, new_left) > 0.0 {
                (left, left_at) = (new_left, i);
            } else {
                add(right);
                (apex, left) = (right, right);
                i = right_at + 1;
                left_at = right_at;
                continue;
            }
        }
        i += 1;
    }
    add(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crossing_takes_time_though_it_is_not_walked() {
        let point = |x: f64, crossing| Waypoint {
            point: DVec3::new(x, 0.0, 0.0),
            crossing,
            left: 0.0,
        };
        let path = Path {
            points: vec![
                point(0.0, None),
                point(4.0, Some(1)),
                point(7.0, None),
                point(9.0, None),
            ],
            partial: false,
            length: 6.0,
            over: Vec::new(),
        };
        assert_eq!(path.seconds(1.5), 6.0);
        assert_eq!(path.seconds(3.0), 3.0);
        assert_eq!(path.seconds_with(1.5, |id| (id == 1).then_some(5.0)), 9.0);
    }
}
