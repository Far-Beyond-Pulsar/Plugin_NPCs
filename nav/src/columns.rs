//! Ground that is told column by column, as a terrain that can be dug is,
//! instead of as triangles: where each cell of a tile's grid is solid, from
//! below upwards.

use std::f64::consts::FRAC_PI_2;
use std::ops::Range;

use glam::{DVec3, Vec2};
use rerecast::{AreaType, Heightfield, Span};

use crate::body::{Grid, TILE_CELLS};
use crate::build;
use crate::tile::TileKey;

/// Solid from here to there, in the grid's rises from height 0.
pub(crate) type Run = [i32; 2];

/// Stands for "all the way down".
const NO_BOTTOM: i32 = i32::MIN;

/// Heights this close to a rise's edge, in rises, are on it.
const HAIR: f64 = 1e-3;

/// The ground under one tile and the margin around it, along x first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Columns {
    /// Where each column's runs end in `runs`.
    ends: Vec<u32>,
    runs: Vec<Run>,
}

/// The columns [`Columns`] wants for a tile: the lowest x and z, how wide a
/// column is, and how many there are along each side.
pub fn wanted(grid: &Grid, key: TileKey) -> ([f64; 2], f64, u32) {
    let (low, _) = build::reach(grid, key);
    (low.to_array(), f64::from(grid.cell), side(grid) as u32)
}

/// The columns it wants for a tile of a ball, as the engine's round areas
/// have them: the face, the lowest of its two angles, the angle a column
/// spans and how many there are along each. They come first angle first, so
/// they have to be [`Columns::swapped`].
pub fn wanted_around(grid: &Grid, key: TileKey) -> Option<(u8, [f64; 2], f64, u32)> {
    let (low, cell, side) = wanted(grid, key);
    let (_, [x, z]) = grid.angles(DVec3::new(low[0], 0.0, low[1]))?;
    let middle = key.origin(grid) + DVec3::new(0.5, 0.0, 0.5) * grid.tile_size();
    let (face, _) = grid.angles(middle)?;
    let ball = grid.ball?;
    let angle = cell / grid.tile_size() / f64::from(ball.tiles) * FRAC_PI_2;
    Some((face, [z, x], angle, side))
}

pub(crate) fn side(grid: &Grid) -> usize {
    usize::from(TILE_CELLS + 2 * build::border(grid))
}

impl Columns {
    /// Add the next column by its open spaces, lowest first, metres. It is
    /// solid under and between them.
    pub fn push(&mut self, grid: &Grid, open: &[[f64; 2]]) {
        let rise = f64::from(grid.rise);
        let whole = |rises: f64| rises.clamp(f64::from(NO_BOTTOM + 1), f64::from(i32::MAX)) as i32;
        let mut bottom = NO_BOTTOM;
        for &[floor, ceiling] in open {
            let top = whole((floor / rise - HAIR).ceil());
            // Too thin a gap for the grid is none.
            match self.runs.last_mut() {
                Some(below) if bottom != NO_BOTTOM && bottom <= below[1] => below[1] = top,
                _ => self.runs.push([bottom, top]),
            }
            if ceiling == f64::INFINITY {
                break;
            }
            bottom = whole((ceiling / rise + HAIR).floor());
        }
        self.ends.push(self.runs.len() as u32);
    }

    /// The same with x and z the other way round.
    pub fn swapped(&self) -> Self {
        let side = self.ends.len().isqrt();
        let mut swapped = Self::default();
        for column in 0..self.ends.len() {
            let from = self.column(column % side * side + column / side);
            swapped.runs.extend_from_slice(&self.runs[from]);
            swapped.ends.push(swapped.runs.len() as u32);
        }
        swapped
    }

    /// Whether nothing is solid.
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The numbers that make it what it is: equal for equal ground.
    pub fn numbers(&self) -> impl Iterator<Item = i32> + '_ {
        let ends = self.ends.iter().map(|&end| end as i32);
        ends.chain(self.runs.iter().flatten().copied())
    }

    /// Where a column is solid, from below upwards.
    pub(crate) fn runs_of(&self, column: usize) -> &[Run] {
        &self.runs[self.column(column)]
    }

    fn column(&self, index: usize) -> Range<usize> {
        let first = index.checked_sub(1).map_or(0, |before| self.ends[before]);
        first as usize..self.ends[index] as usize
    }

    /// The lowest and the highest ground, rises.
    pub(crate) fn heights(&self) -> Option<(i32, i32)> {
        let tops = self.runs.iter().map(|run| run[1]);
        Some((tops.clone().min()?, tops.max()?))
    }

    /// How high the lowest ground is, metres; `None` where a column has none.
    pub fn lowest(&self, grid: &Grid) -> Option<f64> {
        let mut before = 0;
        for &end in &self.ends {
            if std::mem::replace(&mut before, end) == end {
                return None;
            }
        }
        let (lowest, _) = self.heights()?;
        Some(f64::from(lowest) * f64::from(grid.rise))
    }

    /// How high the ground is so far along the tile, from 0 to 1, x first.
    pub fn top_at(&self, grid: &Grid, along: [f64; 2]) -> Option<f64> {
        let cells = f64::from(TILE_CELLS);
        let at = along.map(|at| (at.clamp(0.0, 1.0) * cells) as usize);
        let at =
            at.map(|at| at.min(usize::from(TILE_CELLS) - 1) + usize::from(build::border(grid)));
        let column = at[1] * side(grid) + at[0];
        (column < self.ends.len()).then_some(())?;
        let top = self.runs[self.column(column)].last()?[1];
        Some(f64::from(top) * f64::from(grid.rise))
    }

    /// The top nearest `height`, a step from it at most, in a column.
    fn top_near(&self, column: usize, height: i32, step: i32) -> Option<i32> {
        self.runs[self.column(column)]
            .iter()
            .map(|run| run[1])
            .filter(|top| (top - height).abs() <= step)
            .min_by_key(|top| (top - height).abs())
    }

    /// How far the ground goes up and over how many cells, from `height` in
    /// the column at `at`, `cells` cells each way along an axis. A ledge ends
    /// it: what is behind one says nothing about the slope here.
    fn climb(&self, side: usize, at: [usize; 2], axis: usize, height: i32, reach: Reach) -> f32 {
        let mut ends = [(height, 0); 2];
        for (way, end) in ends.iter_mut().enumerate() {
            let mut at = at;
            for _ in 0..reach.cells {
                at[axis] = match way {
                    0 => at[axis].wrapping_sub(1),
                    _ => at[axis] + 1,
                };
                let next = (at[axis] < side)
                    .then(|| self.top_near(at[1] * side + at[0], end.0, reach.step))
                    .flatten();
                let Some(next) = next else { break };
                *end = (next, end.1 + 1);
            }
        }
        let over = ends[0].1 + ends[1].1;
        // Heights are whole rises, so one of them may be rounding.
        let up = ends[1].0 - ends[0].0;
        ((up.abs() - 1).max(0) * up.signum()) as f32 / over.max(1) as f32
    }

    /// Put it into an empty `field` whose height 0 is `base` rises up, ground
    /// steeper than `slope` (a tangent) not walkable.
    pub(crate) fn fill(
        &self,
        grid: &Grid,
        key: TileKey,
        field: &mut Heightfield,
        base: i32,
        slope: f32,
    ) {
        let stretch = grid.stretch(key);
        let side = side(grid);
        if self.ends.len() != side * side
            || (usize::from(field.width), usize::from(field.height)) != (side, side)
        {
            debug_assert!(false, "{} columns for {side} a side", self.ends.len());
            return;
        }
        let steepest = slope * grid.cell / grid.rise;
        let reach = Reach {
            cells: usize::from(grid.radius.max(3)),
            step: i32::from(grid.step),
        };
        let height = |rises: i32| (i64::from(rises) - i64::from(base)).clamp(0, 65_535) as u16;
        for column in 0..side * side {
            let at = [column % side, column / side];
            let mut above = None;
            for run in self.runs[self.column(column)].iter().rev() {
                let [x, z] = [0, 1].map(|axis| self.climb(side, at, axis, run[1], reach));
                let higher = grid.wider(f64::from(run[1]) * f64::from(grid.rise));
                let area = if stretch.slope(Vec2::new(x, z)) > steepest * higher {
                    AreaType::NOT_WALKABLE
                } else {
                    AreaType::DEFAULT_WALKABLE
                };
                let (min, max) = (height(run[0]), height(run[1]));
                if min < max {
                    above = Some(field.allocated_spans.insert(Span {
                        min,
                        max,
                        area,
                        next: above,
                    }));
                }
            }
            field.spans[column] = above;
        }
    }
}

/// How far around a cell its slope is looked for.
#[derive(Clone, Copy)]
struct Reach {
    cells: usize,
    /// A higher edge than this is a ledge, not a slope. Rises.
    step: i32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::Body;

    #[test]
    fn a_column_is_solid_around_its_open_spaces() {
        let grid = Grid::of(&Body::default(), 1.0);
        let mut columns = Columns::default();
        // Ground with a cave in it, nothing at all, and a crack too thin.
        columns.push(&grid, &[[-3.0, -1.0], [2.0, f64::INFINITY]]);
        columns.push(&grid, &[]);
        columns.push(&grid, &[[0.51, 0.52], [1.0, f64::INFINITY]]);
        assert_eq!(
            columns.runs[columns.column(0)],
            [[NO_BOTTOM, -30], [-10, 20]]
        );
        assert!(columns.column(1).is_empty());
        assert_eq!(columns.runs[columns.column(2)], [[NO_BOTTOM, 10]]);
        assert_eq!(columns.heights(), Some((-30, 20)));
    }
}
