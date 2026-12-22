//! Searches: the cheapest way across the polygons, then the shortest line
//! through them.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use glam::DVec3;

use crate::mesh::{Navmesh, Place, PolygonId, flat};

/// What each kind of ground costs, by its number: 1 is plain, 4 is worth a
/// detour four times as long, infinity is never walked on.
#[derive(Clone, Debug)]
pub struct Costs(pub Vec<f32>);

impl Default for Costs {
    fn default() -> Self {
        Self(vec![1.0])
    }
}

impl Costs {
    fn of(&self, ground: u8) -> f64 {
        f64::from(
            self.0
                .get(usize::from(ground))
                .copied()
                .unwrap_or(1.0)
                .max(0.01),
        )
    }

    fn least(&self) -> f64 {
        self.0
            .iter()
            .map(|&cost| f64::from(cost.max(0.01)))
            .fold(1.0, f64::min)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Waypoint {
    pub point: DVec3,
    /// From here to the next point, by this crossing instead of walking.
    pub crossing: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// From the start to the end, both included.
    pub points: Vec<Waypoint>,
    /// It ends as close to the goal as can be reached, not at it.
    pub partial: bool,
    /// Metres walked; crossings are not counted.
    pub length: f64,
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

struct Reached {
    cost: f64,
    at: DVec3,
    from: Option<(PolygonId, [DVec3; 2], Option<u64>)>,
    closed: bool,
}

#[derive(PartialEq)]
struct Estimate(f64);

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

/// A search that can stop and go on, so a long one is spread over frames.
pub struct Search {
    start: Place,
    goal: Place,
    costs: Costs,
    least: f64,
    revision: u64,
    reached: HashMap<PolygonId, Reached>,
    open: BinaryHeap<Reverse<(Estimate, PolygonId)>>,
}

impl Search {
    /// `reach` metres sideways and `rise` up or down is how far the two ends
    /// may be from the ground.
    pub fn new(
        mesh: &Navmesh,
        from: DVec3,
        to: DVec3,
        reach: f64,
        rise: f64,
        costs: Costs,
    ) -> Result<Self, PathProblem> {
        let start = mesh
            .nearest(from, reach, rise)
            .ok_or(PathProblem::StartOffMesh)?;
        let goal = mesh
            .nearest(to, reach, rise)
            .ok_or(PathProblem::GoalOffMesh)?;
        Ok(Self::between(mesh, start, goal, costs))
    }

    pub fn between(mesh: &Navmesh, start: Place, goal: Place, costs: Costs) -> Self {
        let least = costs.least();
        let left = start.point.distance(goal.point) * least;
        Self {
            start,
            goal,
            costs,
            least,
            revision: mesh.revision(),
            reached: HashMap::from([(
                start.polygon,
                Reached {
                    cost: 0.0,
                    at: start.point,
                    from: None,
                    closed: false,
                },
            )]),
            open: BinaryHeap::from([Reverse((Estimate(left), start.polygon))]),
        }
    }

    /// Look at up to `polygons` more; `None` while there is more to do.
    pub fn step(&mut self, mesh: &Navmesh, polygons: usize) -> Option<Result<Path, PathProblem>> {
        if mesh.revision() != self.revision {
            return Some(Err(PathProblem::Changed));
        }
        for _ in 0..polygons {
            let Some(Reverse((_, id))) = self.open.pop() else {
                return Some(Ok(self.line(mesh, self.closest(mesh))));
            };
            if id == self.goal.polygon {
                return Some(Ok(self.line(mesh, id)));
            }
            let Some(here) = self.reached.get_mut(&id).filter(|reached| !reached.closed) else {
                continue;
            };
            here.closed = true;
            let (cost, at) = (here.cost, here.at);
            let came_from = here.from.map(|(from, ..)| from);
            let ground = self.costs.of(mesh.ground(id).unwrap_or_default());
            for link in mesh.links(id) {
                let entered = self.costs.of(mesh.ground(link.to).unwrap_or_default());
                if Some(link.to) == came_from && link.crossing.is_none() || entered.is_infinite() {
                    continue;
                }
                let (next, spent) = match link.crossing {
                    Some((_, worth)) => (
                        link.opening[1],
                        at.distance(link.opening[0]) * ground + f64::from(worth.max(0.0)),
                    ),
                    None => {
                        let through = toward(link.opening, at, self.goal.point);
                        (through, at.distance(through) * ground)
                    }
                };
                let mut total = cost + spent;
                let mut left = next.distance(self.goal.point) * self.least;
                if link.to == self.goal.polygon {
                    total += next.distance(self.goal.point) * entered;
                    left = 0.0;
                }
                if self
                    .reached
                    .get(&link.to)
                    .is_some_and(|known| known.closed || known.cost <= total)
                {
                    continue;
                }
                let from = Some((
                    id,
                    link.opening,
                    link.crossing.map(|(crossing, _)| crossing),
                ));
                self.reached.insert(
                    link.to,
                    Reached {
                        cost: total,
                        at: next,
                        from,
                        closed: false,
                    },
                );
                self.open.push(Reverse((Estimate(total + left), link.to)));
            }
        }
        None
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
            let point = mesh.on_polygon(id, flat(self.goal.point));
            point.map_or(f64::MAX, |point| point.distance_squared(self.goal.point))
        };
        let reached = self.reached.keys().copied().map(|id| (away(&id), id));
        reached
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(self.start.polygon, |(_, id)| id)
    }

    /// The shortest line through the polygons that lead to `last`.
    fn line(&self, mesh: &Navmesh, last: PolygonId) -> Path {
        let partial = last != self.goal.polygon;
        // Without a way there, as near as the ground leads.
        let nearest = || {
            mesh.on_polygon(last, flat(self.goal.point))
                .unwrap_or(self.reached[&last].at)
        };
        let end = if partial { nearest() } else { self.goal.point };
        let mut openings = Vec::new();
        let mut at = last;
        while let Some((from, opening, crossing)) =
            self.reached.get(&at).and_then(|reached| reached.from)
        {
            openings.push((from, opening, crossing));
            at = from;
        }
        let mut points = vec![Waypoint {
            point: self.start.point,
            crossing: None,
        }];
        let mut walk = Vec::new();
        for (from, [a, b], crossing) in openings.into_iter().rev() {
            if let Some(id) = crossing {
                pull(&mut points, &walk, a);
                walk.clear();
                if let Some(start) = points.last_mut() {
                    start.crossing = Some(id);
                }
                points.push(Waypoint {
                    point: b,
                    crossing: None,
                });
                continue;
            }
            // Left and right as seen from inside the polygon being left.
            let inside = mesh.centre(from).unwrap_or(a);
            let turn = (flat(a) - flat(inside)).perp_dot(flat(b) - flat(inside));
            walk.push(if turn > 0.0 { [b, a] } else { [a, b] });
        }
        pull(&mut points, &walk, end);
        let length = points
            .windows(2)
            .filter(|pair| pair[0].crossing.is_none())
            .map(|pair| pair[0].point.distance(pair[1].point))
            .sum();
        Path {
            points,
            partial,
            length,
        }
    }
}

/// The point of an opening nearest the straight line from `at` to `goal`.
fn toward(opening: [DVec3; 2], at: DVec3, goal: DVec3) -> DVec3 {
    let (a, b) = (flat(opening[0]), flat(opening[1]));
    let (from, along) = (flat(at), flat(goal) - flat(at));
    let side = b - a;
    let turn = side.perp_dot(along);
    let t = if turn.abs() > 1e-9 {
        (from - a).perp_dot(along) / turn
    } else {
        (from - a).dot(side) / side.length_squared().max(1e-12)
    };
    opening[0].lerp(opening[1], t.clamp(0.0, 1.0))
}

/// Pull a string through `openings` (left end, right end) from the last of
/// `points` to `end`, and add its corners.
fn pull(points: &mut Vec<Waypoint>, openings: &[[DVec3; 2]], end: DVec3) {
    let Some(first) = points.last().map(|waypoint| waypoint.point) else {
        return;
    };
    let gate = |i: usize| openings.get(i).copied().unwrap_or([end, end]);
    let turn =
        |apex: DVec3, a: DVec3, b: DVec3| (flat(a) - flat(apex)).perp_dot(flat(b) - flat(apex));
    let same = |a: DVec3, b: DVec3| flat(a).distance_squared(flat(b)) < 1e-8;
    let mut add = |point: DVec3| {
        if points.last().is_none_or(|last| !same(last.point, point)) {
            points.push(Waypoint {
                point,
                crossing: None,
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
