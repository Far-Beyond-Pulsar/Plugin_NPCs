//! The way through open space: from box to box, then pulled straight.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::hash::BuildHasherDefault;

use glam::DVec3;

use super::space::{Node, OpenSpace};
use super::tile::HIGHEST;
use crate::path::{Estimate, Quick};
use crate::tile::TileKey;

/// Boxes a search looks at before it takes the way that leads nearest.
const MOST: usize = 20_000;
/// The same for a goal that is shut in, so that there is no way to it: some
/// boxes around it are enough to tell.
const MOST_SHUT: usize = 500;
const AROUND: usize = 64;
/// How much longer than a straight line a way may be, and by how many metres
/// besides. Open space has no end, so a search has to.
const DETOUR: f64 = 2.0;
const ROOM: f64 = 256.0;
/// How much more what is left counts than what is behind: a search that heads
/// for the goal looks at far fewer boxes, and its way is pulled straight after.
const AHEAD: f64 = 1.2;
/// How far from where it is asked for a way may begin and end, bodies.
const NEAR: f64 = 4.0;
/// Times the corners of a way are pulled in.
const PULLS: usize = 3;

/// A way through open space.
#[derive(Clone, Debug, PartialEq)]
pub struct Flight {
    /// From the start to the end, both included.
    pub points: Vec<DVec3>,
    pub length: f64,
    /// It ends as near to the goal as can be reached, not at it.
    pub partial: bool,
    /// The tiles it goes over that are not there yet: it may not be open.
    pub lacks: Vec<TileKey>,
    /// Boxes that were looked at.
    pub looked_at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NoFlight {
    #[error("it has no room where it is")]
    StartShut,
    #[error("there is no room for it at the goal")]
    GoalShut,
}

/// How a search came to a box.
struct Came {
    from: Option<Node>,
    at: DVec3,
    gone: f64,
    done: bool,
}

impl OpenSpace {
    /// The way from `from` to `to`.
    pub fn flight(&self, from: DVec3, to: DVec3) -> Result<Flight, NoFlight> {
        let grid = &self.grid;
        let near = NEAR * f64::from(grid.cell * f32::from(grid.radius))
            + f64::from(grid.rise * f32::from(grid.height));
        let (first, start) = self.nearest_node(from, near).ok_or(NoFlight::StartShut)?;
        let (last, end) = self.nearest_node(to, near).ok_or(NoFlight::GoalShut)?;
        let mut points = Vec::new();
        let (mut partial, mut looked_at) = (false, 0);
        if self.is_clear(start, end) {
            points.extend([start, end]);
        } else {
            (partial, looked_at) = self.search((first, start), (last, end), &mut points);
            self.pull(&mut points);
        }
        if from != start {
            points.insert(0, from);
        }
        let length = points
            .windows(2)
            .map(|pair| grid.distance(pair[0], pair[1]));
        Ok(Flight {
            length: length.sum(),
            lacks: self.lacks(&points),
            points,
            partial,
            looked_at,
        })
    }

    /// Fills `points`, and says whether they end short of the goal and how many
    /// boxes it looked at.
    fn search(
        &self,
        first: (Node, DVec3),
        last: (Node, DVec3),
        points: &mut Vec<DVec3>,
    ) -> (bool, usize) {
        let ((first, start), (last, end)) = (first, last);
        let most = if self.is_shut_in(last, first) {
            MOST_SHUT
        } else {
            MOST
        };
        let longest = self.grid.distance(start, end) * DETOUR + ROOM;
        let mut came: HashMap<Node, Came, BuildHasherDefault<Quick>> = HashMap::default();
        let mut open = BinaryHeap::new();
        came.insert(
            first,
            Came {
                from: None,
                at: start,
                gone: 0.0,
                done: false,
            },
        );
        open.push((
            Reverse(Estimate(self.grid.distance(start, end))),
            Turn(first),
        ));
        let (mut nearest, mut least) = (first, f64::INFINITY);
        let (mut looked_at, mut found) = (0, false);
        while let Some((_, Turn(node))) = open.pop() {
            let Some(here) = came.get_mut(&node).filter(|here| !here.done) else {
                continue;
            };
            here.done = true;
            let (at, gone) = (here.at, here.gone);
            looked_at += 1;
            if node == last {
                (nearest, found) = (node, true);
                break;
            }
            let left = self.grid.distance(self.inside(node, end), end);
            if left < least {
                (nearest, least) = (node, left);
            }
            if looked_at >= most {
                break;
            }
            self.beside(node, |next| {
                let there = self.enter(node, next, at, end);
                let gone = gone + self.grid.distance(at, there);
                let left = self.grid.distance(there, end);
                let whole = gone + left;
                if whole > longest {
                    return;
                }
                let known = came.get(&next);
                if known.is_some_and(|known| known.done || known.gone <= gone) {
                    return;
                }
                came.insert(
                    next,
                    Came {
                        from: Some(node),
                        at: there,
                        gone,
                        done: false,
                    },
                );
                let hope = gone + left * AHEAD;
                open.push((Reverse(Estimate(hope)), Turn(next)));
            });
        }
        points.push(if found {
            end
        } else {
            self.inside(nearest, end)
        });
        let mut at = Some(nearest);
        while let Some(came) = at.and_then(|node| came.get(&node)) {
            points.push(came.at);
            at = came.from;
        }
        points.reverse();
        (!found, looked_at)
    }

    /// Whether what is open around a box is small, with neither the sky over
    /// it nor `other` in it.
    fn is_shut_in(&self, node: Node, other: Node) -> bool {
        let mut around = vec![node];
        let mut next = 0;
        while let Some(&node) = around.get(next) {
            let is_out = node == other || self.box_of(node).high[1] == HIGHEST;
            if is_out || next == AROUND {
                return false;
            }
            next += 1;
            self.beside(node, |beside| {
                if !around.contains(&beside) {
                    around.push(beside);
                }
            });
        }
        true
    }

    /// The corners of a box, on its map.
    fn corners(&self, node: Node) -> [DVec3; 2] {
        let it = self.box_of(node);
        let origin = node.key.origin(&self.grid);
        let (cell, rise) = (f64::from(self.grid.cell), f64::from(self.grid.rise));
        [it.low, it.high].map(|[x, y, z]| {
            origin
                + DVec3::new(
                    f64::from(x) * cell,
                    f64::from(y) * rise,
                    f64::from(z) * cell,
                )
        })
    }

    /// A place in space on the map that a tile is on.
    fn on_map_of(&self, key: TileKey, at: DVec3) -> DVec3 {
        if self.grid.ball.is_none() {
            return at;
        }
        let middle = key.origin(&self.grid) + DVec3::new(0.5, 0.0, 0.5) * self.grid.tile_size();
        // From the other side of the ball every way there is as good.
        self.grid.beside(middle, at).unwrap_or(middle)
    }

    /// The place in a box that is nearest to `at`, both in space.
    fn inside(&self, node: Node, at: DVec3) -> DVec3 {
        let [low, high] = self.corners(node);
        let at = self.on_map_of(node.key, at);
        self.grid.to_space(at.clamp(low, high))
    }

    /// Where to go from one box into another that shares a side with it, on
    /// the way from `at` to `goal`. All in space.
    fn enter(&self, from: Node, into: Node, at: DVec3, goal: DVec3) -> DVec3 {
        let grid = &self.grid;
        let here = self.on_map_of(from.key, at);
        let ahead = if grid.ball.is_none() {
            goal
        } else {
            // As far as leads out of any box, but not round the ball.
            let far = 2.0 * grid.tile_size() / grid.around_to(at, goal).max(1e-9);
            self.on_map_of(from.key, grid.between(at, goal, far.min(1.0)))
        };
        let own = self.corners(from);
        let is_beside = |side| from.key.beside(side) == into.key;
        if from.key == into.key || (0..4).any(is_beside) {
            let other = self.corners(into);
            let (low, high) = (own[0].max(other[0]), own[1].min(other[1]));
            return grid.to_space(self.through([low, high], here, ahead));
        }
        // Over the edge of a map: to its side first, and on into the other.
        let side = (0..4).find(|&side| grid.across(from.key, side).0 == into.key);
        let [mut low, mut high] = own;
        match side {
            Some(0) => high.x = low.x,
            Some(1) => low.x = high.x,
            Some(2) => high.z = low.z,
            _ => low.z = high.z,
        }
        let side = grid.to_space(self.through([low, high], here, ahead));
        self.inside(into, side)
    }

    /// Where the line from `at` to `goal` goes through what is between two
    /// corners and is flat along one axis, or the nearest place there.
    fn through(&self, [low, high]: [DVec3; 2], at: DVec3, goal: DVec3) -> DVec3 {
        // Rounding may put one a hair over the other.
        let high = high.max(low);
        let (cell, rise) = (f64::from(self.grid.cell), f64::from(self.grid.rise));
        let thin = (high - low) / DVec3::new(cell, rise, cell);
        let axis = if thin.x <= thin.y.min(thin.z) {
            0
        } else if thin.y <= thin.z {
            1
        } else {
            2
        };
        let way = goal - at;
        let share = (low[axis] - at[axis]) / way[axis];
        let across = if (0.0..=1.0).contains(&share) {
            at + way * share
        } else {
            at
        };
        across.clamp(low, high)
    }

    /// Leave out the points that a way does not need, and pull in its corners.
    pub(super) fn pull(&self, points: &mut Vec<DVec3>) {
        self.shorten(points);
        for _ in 0..PULLS {
            if points.len() < 3 {
                return;
            }
            for corner in 1..points.len() - 1 {
                let (before, here, after) =
                    (points[corner - 1], points[corner], points[corner + 1]);
                let way = after - before;
                let share = (here - before).dot(way) / way.length_squared().max(1e-12);
                let straight = self.grid.between(before, after, share.clamp(0.0, 1.0));
                // As near to the straight line as both legs stay open.
                let (mut good, mut bad) = (0.0, 1.0);
                for _ in 0..6 {
                    let middle = (good + bad) * 0.5;
                    let at = self.grid.between(here, straight, middle);
                    if self.is_clear(before, at) && self.is_clear(at, after) {
                        good = middle;
                    } else {
                        bad = middle;
                    }
                }
                points[corner] = self.grid.between(here, straight, good);
            }
            self.shorten(points);
        }
    }

    fn shorten(&self, points: &mut Vec<DVec3>) {
        let mut kept = Vec::with_capacity(points.len());
        let mut at = 0;
        kept.push(points[0]);
        while at + 1 < points.len() {
            // The last one in a row that is seen from here.
            let ahead = at + 2..points.len();
            let seen = ahead.take_while(|&next| self.is_clear(points[at], points[next]));
            at = seen.last().unwrap_or(at + 1);
            kept.push(points[at]);
        }
        *points = kept;
    }
}

/// Of two that cost the same it does not matter which comes first, but it is
/// always the same one.
#[derive(PartialEq, Eq)]
struct Turn(Node);

impl Turn {
    fn number(&self) -> (i32, i32, u16) {
        (self.0.key.x, self.0.key.z, self.0.number)
    }
}

impl PartialOrd for Turn {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Turn {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.number().cmp(&other.number())
    }
}
