//! Which columns a solid is in, and between which heights: every one that it
//! touches, so that nothing thin is missed between two of them.

use glam::{DVec2, DVec3};

use super::tile::{HIGHEST, LOWEST, Run};
use crate::body::Grid;
use crate::build::{Solid, gather_around, reach};
use crate::tile::TileKey;

/// What only touches a column's side is not in it, columns.
const HAIR: f64 = 1e-6;

pub(super) struct Raster {
    /// The corner of the columns on the map.
    low: DVec2,
    side: usize,
    cell: f64,
    rise: f64,
    /// Of the solid at hand, between which heights it is in each column.
    spans: Vec<[f64; 2]>,
    touched: Vec<usize>,
}

const NOWHERE: [f64; 2] = [f64::INFINITY, f64::NEG_INFINITY];

impl Raster {
    pub fn new(grid: &Grid, low: DVec2, side: usize) -> Self {
        Self {
            low,
            side,
            cell: grid.cell.into(),
            rise: grid.rise.into(),
            spans: vec![NOWHERE; side * side],
            touched: Vec::new(),
        }
    }

    /// Tell `add` where `solid` is in the columns of the tile at `key`.
    pub fn solid(
        &mut self,
        grid: &Grid,
        key: TileKey,
        solid: &Solid,
        add: &mut impl FnMut(usize, Run),
    ) {
        if grid.ball.is_some() {
            gather_around(grid, key, solid, &mut |corners| {
                self.triangle(corners, solid.filled, add);
            });
        } else {
            let (low, high) = reach(grid, key);
            for triangle in &solid.triangles {
                let corner = |i: u32| solid.vertices.get(i as usize);
                let [Some(a), Some(b), Some(c)] = triangle.map(corner) else {
                    continue;
                };
                let corners = [a, b, c].map(|at| solid.origin + at.as_dvec3());
                let least = corners[0].min(corners[1]).min(corners[2]);
                let most = corners[0].max(corners[1]).max(corners[2]);
                let is_in = least.x <= high.x
                    && most.x >= low.x
                    && least.z <= high.y
                    && most.z >= low.y;
                if is_in {
                    self.triangle(corners, solid.filled, add);
                }
            }
        }
        // It is convex: all between its lowest and its highest side is it.
        for column in self.touched.drain(..) {
            let span = std::mem::replace(&mut self.spans[column], NOWHERE);
            add(column, run(span, self.rise));
        }
    }

    fn triangle(&mut self, corners: [DVec3; 3], filled: bool, add: &mut impl FnMut(usize, Run)) {
        if corners.iter().any(|corner| !corner.is_finite()) {
            return;
        }
        // Along x and z in columns, and up in metres.
        let on = corners.map(|at| {
            DVec3::new(
                (at.x - self.low.x) / self.cell,
                at.y,
                (at.z - self.low.y) / self.cell,
            )
        });
        let whole = Polygon::of(on);
        for z in self.range(&whole, 2) {
            let row = whole.between(2, z as f64);
            for x in self.range(&row, 0) {
                let part = row.between(0, x as f64);
                let Some(span) = part.ends(1) else { continue };
                let column = z * self.side + x;
                if !filled {
                    add(column, run(span, self.rise));
                    continue;
                }
                let known = &mut self.spans[column];
                if *known == NOWHERE {
                    self.touched.push(column);
                }
                *known = [known[0].min(span[0]), known[1].max(span[1])];
            }
        }
    }

    /// The columns along an axis that a polygon is in.
    fn range(&self, polygon: &Polygon, axis: usize) -> std::ops::Range<usize> {
        let Some([low, high]) = polygon.ends(axis) else {
            return 0..0;
        };
        let first = (low + HAIR).floor();
        let last = (high - HAIR).floor().max(first);
        let within = |at: f64| at.clamp(0.0, self.side as f64) as usize;
        within(first)..within(last + 1.0)
    }
}

fn run([low, high]: [f64; 2], rise: f64) -> Run {
    let whole = |rises: f64| rises.clamp(LOWEST.into(), HIGHEST.into()) as i32;
    let (low, high) = ((low / rise + HAIR).floor(), (high / rise - HAIR).ceil());
    // What is as thin as paper is still in the way.
    [whole(low), whole(high.max(low + 1.0))]
}

/// A triangle, cut at most four times.
struct Polygon {
    corners: [DVec3; 8],
    count: usize,
}

impl Polygon {
    fn of(triangle: [DVec3; 3]) -> Self {
        let mut corners = [DVec3::ZERO; 8];
        corners[..3].copy_from_slice(&triangle);
        Self { corners, count: 3 }
    }

    /// From where to where it is along an axis.
    fn ends(&self, axis: usize) -> Option<[f64; 2]> {
        let all = self.corners[..self.count].iter().map(|at| at[axis]);
        let ends = all.fold(NOWHERE, |[low, high], at| [low.min(at), high.max(at)]);
        (self.count > 0).then_some(ends)
    }

    /// The part of it from `low` to one more along an axis.
    fn between(&self, axis: usize, low: f64) -> Self {
        let high = |at: &DVec3| low + 1.0 - at[axis];
        self.cut(|at| at[axis] - low).cut(high)
    }

    /// The part of it where `inside` is not below zero.
    fn cut(&self, inside: impl Fn(&DVec3) -> f64) -> Self {
        let mut cut = Self {
            corners: [DVec3::ZERO; 8],
            count: 0,
        };
        let mut add = |at: DVec3| {
            if let Some(corner) = cut.corners.get_mut(cut.count) {
                *corner = at;
                cut.count += 1;
            }
        };
        for i in 0..self.count {
            let (a, b) = (self.corners[i], self.corners[(i + 1) % self.count]);
            let (in_a, in_b) = (inside(&a), inside(&b));
            if in_a >= 0.0 {
                add(a);
            }
            if (in_a < 0.0) != (in_b < 0.0) && in_a != in_b {
                add(a.lerp(b, in_a / (in_a - in_b)));
            }
        }
        cut
    }
}
