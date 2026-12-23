//! What ground hides: whether a hill, a cave's wall or a tree stands between
//! two points.
//!
//! Tiles are read from the same columns as the ground that is walked on
//! ([`crate::columns`]), so a view opens where somebody digs, when the way
//! does. Cells are twice as wide as the grid's. Each group of them knows its
//! highest point, and a line above that passes over all of them at once.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{DVec2, DVec3};

use crate::body::{Grid, TILE_CELLS};
use crate::build;
use crate::columns::Columns;
use crate::tile::TileKey;

/// Grid cells along a cell of a screen, those along a tile, and those along a
/// group of them.
const WIDE: usize = 2;
const SIDE: usize = TILE_CELLS as usize / WIDE;
const GROUP: usize = 8;
const GROUPS: usize = SIDE / GROUP;

/// Something solid over open space: a cave's roof, a tree's crown.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Over {
    cell: u16,
    bottom: i16,
    top: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Group {
    highest: i16,
    /// Where its part of [`Screen::over`] ends.
    end: u16,
}

/// The ground of one tile. Heights are in the grid's rises, from `base`.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    base: i32,
    /// How high it is solid from below, group by group.
    ground: Vec<i16>,
    over: Vec<Over>,
    groups: [Group; GROUPS * GROUPS],
}

impl Screen {
    /// `None` where there is no ground.
    pub fn of(columns: &Columns, grid: &Grid) -> Option<Self> {
        let (base, _) = columns.heights()?;
        let near = |height: i32| {
            let most = i32::from(i16::MAX);
            height.saturating_sub(base).clamp(-most, most) as i16
        };
        let (row, border) = (crate::columns::side(grid), usize::from(build::border(grid)));
        let mut screen = Self {
            base,
            ground: Vec::with_capacity(SIDE * SIDE),
            over: Vec::new(),
            groups: Default::default(),
        };
        let mut runs = Vec::new();
        for cell in 0..SIDE * SIDE {
            let [x, z] = place(cell).map(|at| at * WIDE + border);
            // Whatever is solid in one of its cells is solid in all.
            runs.clear();
            for (x, z) in [(x, z), (x + 1, z), (x, z + 1), (x + 1, z + 1)] {
                runs.extend_from_slice(columns.runs_of(z * row + x));
            }
            runs.sort_unstable();
            let mut whole: Option<[i32; 2]> = None;
            let mut ground = i16::MIN;
            let mut add = |[bottom, top]: [i32; 2], over: &mut Vec<Over>| {
                if bottom == i32::MIN {
                    ground = near(top);
                } else {
                    over.push(Over {
                        cell: cell as u16,
                        bottom: near(bottom),
                        top: near(top),
                    });
                }
            };
            for &run in &runs {
                match &mut whole {
                    Some(whole) if run[0] <= whole[1] => whole[1] = whole[1].max(run[1]),
                    _ => {
                        if let Some(done) = whole.replace(run) {
                            add(done, &mut screen.over);
                        }
                    }
                }
            }
            if let Some(last) = whole {
                add(last, &mut screen.over);
            }
            screen.ground.push(ground);
            let group = &mut screen.groups[cell / (GROUP * GROUP)];
            if cell % (GROUP * GROUP) == 0 {
                group.highest = i16::MIN;
            }
            let top = runs.iter().map(|run| near(run[1])).max();
            group.highest = group.highest.max(top.unwrap_or(i16::MIN));
            group.end = screen.over.len() as u16;
        }
        Some(screen)
    }

    /// What it holds in memory.
    pub fn bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(&self.ground[..]) + size_of_val(&self.over[..])
    }

    /// Whether it is solid somewhere from `low` to `high` in a cell.
    fn is_solid(&self, group: usize, cell: usize, low: f64, high: f64) -> bool {
        let start = group
            .checked_sub(1)
            .map_or(0, |before| self.groups[before].end);
        let mut over = self.over[usize::from(start)..usize::from(self.groups[group].end)].iter();
        low < f64::from(self.ground[cell])
            || over.any(|over| {
                usize::from(over.cell) == cell
                    && low < f64::from(over.top)
                    && high > f64::from(over.bottom)
            })
    }
}

/// Where in its tile a cell is.
fn place(cell: usize) -> [usize; 2] {
    let (group, within) = (cell / (GROUP * GROUP), cell % (GROUP * GROUP));
    [
        group % GROUPS * GROUP + within % GROUP,
        group / GROUPS * GROUP + within / GROUP,
    ]
}

/// The ground of a level.
#[derive(Clone, Debug)]
pub struct Screens {
    grid: Grid,
    tiles: HashMap<TileKey, Arc<Screen>>,
}

impl Screens {
    pub fn new(grid: Grid) -> Self {
        Self {
            grid,
            tiles: HashMap::new(),
        }
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn set(&mut self, key: TileKey, screen: Option<Arc<Screen>>) {
        match screen {
            Some(screen) => self.tiles.insert(key, screen),
            None => self.tiles.remove(&key),
        };
    }

    /// Whether the ground hides `to` from `from`. Where no ground is known,
    /// nothing does. Neither is in the ground: what is around them that
    /// closely is a wall they stand at.
    pub fn hides(&self, from: DVec3, to: DVec3) -> bool {
        if self.tiles.is_empty() || !from.is_finite() || !to.is_finite() {
            return false;
        }
        let (cell, rise) = (
            f64::from(self.grid.cell) * WIDE as f64,
            f64::from(self.grid.rise),
        );
        let near = cell / from.distance(to).max(cell * 2.0);
        let (from, to) = (from.lerp(to, near), to.lerp(from, near));
        let ends = [from, to].map(|at| DVec2::new(at.x, at.z) / cell);
        let height = |along: f64| (from.y + (to.y - from.y) * along) / rise;
        let mut tile: Option<(TileKey, Option<&Screen>)> = None;
        let groups = GROUPS as i32;
        cross(ends, GROUP as f64, |[x, z], start, end| {
            let key = TileKey {
                x: x.div_euclid(groups),
                z: z.div_euclid(groups),
            };
            if tile.is_none_or(|(known, _)| known != key) {
                tile = Some((key, self.tiles.get(&key).map(|screen| &**screen)));
            }
            let Some((_, Some(screen))) = tile else {
                return false;
            };
            let base = f64::from(screen.base);
            let (first, last) = (height(start) - base, height(end) - base);
            let group = (z.rem_euclid(groups) * groups + x.rem_euclid(groups)) as usize;
            if first.min(last) >= f64::from(screen.groups[group].highest) {
                return false;
            }
            // Down to its cells.
            let corner = DVec2::new(x.into(), z.into()) * GROUP as f64;
            let within = [start, end].map(|along| ends[0].lerp(ends[1], along) - corner);
            cross(within, 1.0, |cell, from, to| {
                // Rounding may put an end a hair outside.
                let [x, z] = cell.map(|at| at.clamp(0, GROUP as i32 - 1) as usize);
                let cell = group * GROUP * GROUP + z * GROUP + x;
                let [from, to] = [from, to].map(|along| first + (last - first) * along);
                screen.is_solid(group, cell, from.min(to), from.max(to))
            })
        })
    }
}

/// Every square of `size` on the straight way between two points, in order,
/// with how far along the way it is entered and left, until `stop` says so.
fn cross(
    [from, to]: [DVec2; 2],
    size: f64,
    mut stop: impl FnMut([i32; 2], f64, f64) -> bool,
) -> bool {
    let way = to - from;
    let mut square = [from.x, from.y].map(|at| (at / size).floor() as i32);
    let (mut next, mut each, mut step) = ([f64::INFINITY; 2], [0.0; 2], [0; 2]);
    for axis in 0..2 {
        if way[axis] != 0.0 {
            step[axis] = if way[axis] > 0.0 { 1 } else { -1 };
            let edge = f64::from(square[axis] + i32::from(way[axis] > 0.0)) * size;
            next[axis] = (edge - from[axis]) / way[axis];
            each[axis] = size / way[axis].abs();
        }
    }
    let mut start = 0.0;
    loop {
        let axis = usize::from(next[1] < next[0]);
        let end = next[axis].min(1.0);
        if stop(square, start, end) {
            return true;
        }
        if next[axis] >= 1.0 {
            return false;
        }
        start = end;
        square[axis] += step[axis];
        next[axis] += each[axis];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Body;

    /// From 0 to 1, the same every time.
    fn numbers() -> impl FnMut() -> f64 {
        let mut state = 11u64;
        move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as f64 / f64::from(1u32 << 31)
        }
    }

    /// Hills with a wall and a flat roof on them, `side` tiles each way.
    fn open(x: f64, z: f64) -> Vec<[f64; 2]> {
        let ground = 3.0 * (x * 0.21).sin() * (z * 0.17).cos();
        if (8.0..8.6).contains(&x) && (0.0..20.0).contains(&z) {
            vec![[ground + 3.0, f64::INFINITY]]
        } else if (12.0..24.0).contains(&x) && (4.0..16.0).contains(&z) {
            vec![[ground, 5.0], [5.5, f64::INFINITY]]
        } else {
            vec![[ground, f64::INFINITY]]
        }
    }

    fn screens(side: i32) -> Screens {
        let grid = Grid::of(&Body::default(), 1.0);
        let mut screens = Screens::new(grid);
        for (x, z) in (-side..side).flat_map(|z| (-side..side).map(move |x| (x, z))) {
            let key = TileKey { x, z };
            let ([low_x, low_z], cell, count) = crate::columns::wanted(&grid, key);
            let mut columns = Columns::default();
            for (i, j) in (0..count).flat_map(|j| (0..count).map(move |i| (i, j))) {
                let at = |low: f64, n: u32| low + (f64::from(n) + 0.5) * cell;
                columns.push(&grid, &open(at(low_x, i), at(low_z, j)));
            }
            screens.set(key, Screen::of(&columns, &grid).map(Arc::new));
        }
        screens
    }

    #[test]
    fn a_line_is_hidden_where_the_ground_is_in_it() {
        let screens = screens(4);
        let mut any = numbers();
        let mut eye = || {
            let (x, z) = (any() * 70.0 - 35.0, any() * 70.0 - 35.0);
            let floors = open(x, z);
            DVec3::new(x, floors[0][0] + 0.3 + any() * 2.0, z)
        };
        let (mut wrong, mut hidden) = (0, 0);
        for _ in 0..4000 {
            let (from, to) = (eye(), eye());
            let steps = (from.distance(to) / 0.05).ceil();
            let is_solid = |n: i32| {
                let at = from.lerp(to, f64::from(n) / steps);
                let is_in = |[low, high]: &[f64; 2]| (*low..*high).contains(&at.y);
                !open(at.x, at.z).iter().any(is_in)
            };
            let slow = (0..=steps as i32).any(is_solid);
            hidden += usize::from(slow);
            wrong += usize::from(slow != screens.hides(from, to));
        }
        println!("{hidden} of 4000 hidden, {wrong} not as a slow look says");
        assert!((1000..3000).contains(&hidden));
        // Cells of 30 cm make edges that much wider.
        assert!(wrong < 160, "{wrong} of 4000 wrong");
    }

    #[test]
    fn walls_roofs_and_open_sky() {
        let screens = screens(4);
        let over = |x: f64, z: f64, up: f64| DVec3::new(x, open(x, z)[0][0] + up, z);
        assert!(screens.hides(over(5.0, 10.0, 1.6), over(11.0, 10.0, 1.6)));
        assert!(!screens.hides(over(5.0, 10.0, 1.6), over(5.0, 12.0, 1.6)));
        // Through the roof, and beside it from below.
        let above = DVec3::new(18.0, 9.0, 10.0);
        assert!(screens.hides(over(18.0, 10.0, 1.6), above));
        assert!(!screens.hides(over(18.0, 10.0, 1.6), over(18.0, 14.0, 1.6)));
        // Straight up and down, and beyond the ground that is known.
        assert!(!screens.hides(above, above + DVec3::Y * 50.0));
        assert!(!screens.hides(DVec3::splat(900.0), DVec3::splat(950.0)));
    }
}
