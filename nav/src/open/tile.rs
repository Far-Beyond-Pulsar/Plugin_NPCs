//! One tile of open space, from what is solid in and around it.

use glam::{DVec2, DVec3};

use super::boxes::{self, OpenBox};
use super::raster::Raster;
use crate::body::{Grid, TILE_CELLS};
use crate::build::{self, Solid};
use crate::columns::{Columns, side};
use crate::tile::TileKey;

/// Heights in the grid's rises. What has no end ends here.
pub(super) const LOWEST: i32 = i32::MIN / 4;
pub(super) const HIGHEST: i32 = i32::MAX / 4;

pub(super) const SIDE: usize = TILE_CELLS as usize;
/// Columns along the side of a square whose sky is known.
pub(super) const SQUARE: usize = 8;

/// Metres under everything, where a column that has no floor is asked what
/// liquid it is in.
const DEEP: f64 = 1.0e5;

/// Between which heights a column is open or solid, rises.
pub(super) type Run = [i32; 2];

/// Sets how far under the surface of a liquid each place in space is, metres;
/// `None` where there is none over it.
pub type Depths<'a> = &'a dyn Fn(&[DVec3], &mut [Option<f64>]);

/// Where the middle of a body can be in a tile.
#[derive(Clone, Debug)]
pub struct OpenTile {
    /// Which of the lists each column has: beside each other they are mostly
    /// the same. None where all have the first.
    lists: Vec<u16>,
    /// Where each list ends in `open`.
    ends: Vec<u32>,
    /// From below upwards.
    open: Vec<Run>,
    /// Over which height all is open in each square of [`SQUARE`] columns a
    /// side.
    skies: Vec<i32>,
    pub(super) boxes: Vec<OpenBox>,
    /// Which boxes share a side with each, by where each box's end.
    beside_ends: Vec<u32>,
    beside: Vec<u16>,
}

impl OpenTile {
    /// The tile at `key`, from the solids that reach into it
    /// ([`build::reach`]) and the ground under it
    /// ([`crate::columns::wanted`]). With `depths` only what is in a liquid is
    /// open, so deep that the body is under its surface.
    pub fn new<'a>(
        grid: &Grid,
        key: TileKey,
        solids: impl IntoIterator<Item = &'a Solid>,
        ground: Option<&Columns>,
        depths: Option<Depths>,
    ) -> Self {
        let mut columns = open_columns(grid, key, solids, ground);
        if let Some(depths) = depths {
            keep_wet(grid, key, &mut columns, depths);
        }
        let mut tile = Self {
            lists: Vec::with_capacity(SIDE * SIDE),
            ends: Vec::new(),
            open: Vec::new(),
            skies: vec![LOWEST; (SIDE / SQUARE).pow(2)],
            boxes: boxes::cut(&columns),
            beside_ends: Vec::new(),
            beside: Vec::new(),
        };
        tile.keep(&columns);
        tile.join();
        tile
    }

    fn keep(&mut self, columns: &[Vec<Run>]) {
        let mut numbers = std::collections::HashMap::new();
        for (column, open) in columns.iter().enumerate() {
            let number = *numbers.entry(open).or_insert_with(|| {
                self.open.extend_from_slice(open);
                self.ends.push(self.open.len() as u32);
                self.ends.len() as u16 - 1
            });
            self.lists.push(number);
            let top = open.last().filter(|top| top[1] == HIGHEST);
            let sky = &mut self.skies[square(column)];
            *sky = top.map_or(HIGHEST, |top| top[0]).max(*sky);
        }
        if self.ends.len() == 1 {
            self.lists = Vec::new();
        }
        self.open.shrink_to_fit();
        self.ends.shrink_to_fit();
    }

    /// Find which boxes share a side.
    fn join(&mut self) {
        let mut through = vec![Vec::new(); SIDE * SIDE];
        for (number, it) in self.boxes.iter().enumerate() {
            for column in it.columns() {
                through[column].push(number as u16);
            }
        }
        let mut seen = vec![usize::MAX; self.boxes.len()];
        for (number, it) in self.boxes.iter().enumerate() {
            seen[number] = number;
            let mut add = |other: u16, meets: bool| {
                if meets && std::mem::replace(&mut seen[usize::from(other)], number) != number {
                    self.beside.push(other);
                }
            };
            for column in it.around() {
                for &other in &through[column] {
                    let beside = &self.boxes[usize::from(other)];
                    let meets = beside.low[1] < it.high[1] && it.low[1] < beside.high[1];
                    add(other, meets);
                }
            }
            for column in it.columns() {
                for &other in &through[column] {
                    let over = &self.boxes[usize::from(other)];
                    let meets = over.low[1] == it.high[1] || it.low[1] == over.high[1];
                    add(other, meets);
                }
            }
            self.beside_ends.push(self.beside.len() as u32);
        }
        self.beside.shrink_to_fit();
    }

    /// Where a column is open.
    pub(super) fn of(&self, column: usize) -> &[Run] {
        let list = self.lists.get(column).copied().unwrap_or(0);
        slice(&self.ends, &self.open, usize::from(list))
    }

    /// Over which height all is open in the square that `column` is in.
    pub(super) fn sky(&self, column: usize) -> i32 {
        self.skies[square(column)]
    }

    pub(super) fn beside(&self, number: u16) -> &[u16] {
        slice(&self.beside_ends, &self.beside, usize::from(number))
    }

    /// How many boxes its open space is.
    pub fn boxes(&self) -> usize {
        self.boxes.len()
    }

    /// Bytes it takes.
    pub fn size(&self) -> usize {
        size_of_val(&*self.lists)
            + size_of_val(&*self.ends)
            + size_of_val(&*self.open)
            + size_of_val(&*self.skies)
            + size_of_val(&*self.boxes)
            + size_of_val(&*self.beside_ends)
            + size_of_val(&*self.beside)
    }
}

fn square(column: usize) -> usize {
    column / SIDE / SQUARE * (SIDE / SQUARE) + column % SIDE / SQUARE
}

fn slice<'a, T>(ends: &[u32], all: &'a [T], number: usize) -> &'a [T] {
    let from = number.checked_sub(1).map_or(0, |before| ends[before]);
    &all[from as usize..ends[number] as usize]
}

/// Between which heights each column is open to the middle of a body.
fn open_columns<'a>(
    grid: &Grid,
    key: TileKey,
    solids: impl IntoIterator<Item = &'a Solid>,
    ground: Option<&Columns>,
) -> Vec<Vec<Run>> {
    let (side, edge) = (side(grid), usize::from(build::border(grid)));
    let mut wide: Vec<Vec<Run>> = vec![Vec::new(); side * side];
    if let Some(ground) = ground.filter(|ground| !ground.is_empty()) {
        for (column, runs) in wide.iter_mut().enumerate() {
            runs.extend_from_slice(ground.runs_of(column));
        }
    }
    let (low, _) = build::reach(grid, key);
    let mut raster = Raster::new(grid, low, side);
    for solid in solids {
        raster.solid(grid, key, solid, &mut |column, run| wide[column].push(run));
    }
    // Wider up and down by half the body. An odd height is rounded up.
    let half = i32::from(grid.height.div_ceil(2));
    for runs in &mut wide {
        for run in runs.iter_mut() {
            let bottom = run[0].saturating_sub(half).max(LOWEST);
            *run = [bottom, run[1].saturating_add(half).min(HIGHEST)];
        }
        join_runs(runs);
    }
    // And to the sides by its radius: by every column that is anywhere nearer
    // to this one than that.
    let reach = isize::from(grid.radius as i16);
    let off = |cells: isize| (cells.abs() - 1).max(0).pow(2);
    let around = (-reach..=reach).flat_map(|z| (-reach..=reach).map(move |x| (x, z)));
    let near = around.filter(|&(x, z)| off(x) + off(z) < reach * reach);
    let near: Vec<isize> = near.map(|(x, z)| z * side as isize + x).collect();
    let mut solid: Vec<Run> = Vec::new();
    let mut open = Vec::with_capacity(SIDE * SIDE);
    for z in 0..SIDE {
        for x in 0..SIDE {
            let at = ((z + edge) * side + x + edge) as isize;
            solid.clear();
            for by in &near {
                solid.extend_from_slice(&wide[(at + by) as usize]);
            }
            join_runs(&mut solid);
            let mut runs = Vec::with_capacity(solid.len() + 1);
            let mut from = LOWEST;
            for &[bottom, top] in &solid {
                if bottom > from {
                    runs.push([from, bottom]);
                }
                from = top;
            }
            if from < HIGHEST {
                runs.push([from, HIGHEST]);
            }
            open.push(runs);
        }
    }
    open
}

/// Make one of those that touch, from below upwards.
fn join_runs(runs: &mut Vec<Run>) {
    if runs.len() > 1 {
        runs.sort_unstable();
        runs.dedup_by(|next, run| {
            let touches = next[0] <= run[1];
            if touches {
                run[1] = run[1].max(next[1]);
            }
            touches
        });
    }
}

/// Leave of what is open what is under the surface of a liquid.
fn keep_wet(grid: &Grid, key: TileKey, columns: &mut [Vec<Run>], depths: Depths) {
    let (cell, rise) = (f64::from(grid.cell), f64::from(grid.rise));
    let half = f64::from(grid.height) * 0.5;
    let deep = grid.ball.map_or(DEEP, |ball| ball.radius * 0.9);
    let bottom = |run: &Run| f64::from(run[0]).max(-deep / rise);
    let mut points = Vec::new();
    for (column, runs) in columns.iter().enumerate() {
        let at = DVec2::new((column % SIDE) as f64 + 0.5, (column / SIDE) as f64 + 0.5) * cell;
        let at = key.origin(grid) + DVec3::new(at.x, 0.0, at.y);
        let bottoms = runs.iter().map(|run| at.with_y(bottom(run) * rise));
        points.extend(bottoms.map(|at| grid.to_space(at)));
    }
    let mut wet = vec![None; points.len()];
    depths(&points, &mut wet);
    let mut wet = wet.into_iter();
    for runs in columns {
        runs.retain_mut(|run| {
            let Some(Some(depth)) = wet.next() else {
                return false;
            };
            let surface = bottom(run) + depth / rise - half;
            run[1] = run[1].min(surface.floor().clamp(LOWEST.into(), HIGHEST.into()) as i32);
            run[0] < run[1]
        });
    }
}
