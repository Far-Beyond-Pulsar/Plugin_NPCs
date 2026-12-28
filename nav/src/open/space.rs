//! The tiles of open space that are there, joined at their sides, and lines
//! through them.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::sync::Arc;

use glam::DVec3;

use super::boxes::OpenBox;
use super::tile::{HIGHEST, LOWEST, OpenTile, Run, SIDE, SQUARE};
use crate::body::Grid;
use crate::path::Quick;
use crate::tile::TileKey;

/// A box that a search goes through: of a tile, or all of one that is not
/// there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Node {
    pub key: TileKey,
    pub number: u16,
}

/// The number of a tile that is not there.
pub(super) const UNKNOWN: u16 = u16::MAX;
const WHOLE: OpenBox = OpenBox {
    low: [0, LOWEST, 0],
    high: [SIDE as i32, HIGHEST, SIDE as i32],
};

struct Held {
    tile: Arc<OpenTile>,
    /// By side, pairs of a box and one across that side, in order.
    across: [Vec<(u16, u16)>; 4],
}

/// Where a body can fly.
pub struct OpenSpace {
    pub(super) grid: Grid,
    tiles: HashMap<TileKey, Held, BuildHasherDefault<Quick>>,
}

impl OpenSpace {
    pub fn new(grid: Grid) -> Self {
        Self {
            grid,
            tiles: HashMap::default(),
        }
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn tile(&self, key: TileKey) -> Option<&Arc<OpenTile>> {
        self.tiles.get(&key).map(|held| &held.tile)
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = TileKey> + '_ {
        self.tiles.keys().copied()
    }

    /// Put a tile there, or another one in its place.
    pub fn insert(&mut self, key: TileKey, tile: Arc<OpenTile>) {
        let mut across: [Vec<(u16, u16)>; 4] = Default::default();
        for (side, joins) in across.iter_mut().enumerate() {
            let (there, theirs, turned) = self.grid.across(key, side);
            let Some(other) = self.tiles.get_mut(&there) else {
                continue;
            };
            *joins = joined([(&tile, side), (&other.tile, theirs)], turned);
            let mut back: Vec<_> = joins.iter().map(|&(a, b)| (b, a)).collect();
            back.sort_unstable();
            other.across[theirs] = back;
        }
        self.tiles.insert(key, Held { tile, across });
    }

    pub fn remove(&mut self, key: TileKey) {
        if self.tiles.remove(&key).is_some() {
            for side in 0..4 {
                let (there, theirs, _) = self.grid.across(key, side);
                if let Some(other) = self.tiles.get_mut(&there) {
                    other.across[theirs].clear();
                }
            }
        }
    }

    pub(super) fn box_of(&self, node: Node) -> OpenBox {
        match self.tiles.get(&node.key) {
            Some(held) if node.number != UNKNOWN => held.tile.boxes[usize::from(node.number)],
            _ => WHOLE,
        }
    }

    /// The boxes that share a side with one.
    pub(super) fn beside(&self, node: Node, mut visit: impl FnMut(Node)) {
        let held = self.tiles.get(&node.key).filter(|_| node.number != UNKNOWN);
        if let Some(held) = held {
            let key = node.key;
            let own = held.tile.beside(node.number).iter();
            own.for_each(|&number| visit(Node { key, number }));
        }
        let it = self.box_of(node);
        for side in 0..4 {
            if it.along(side).is_none() {
                continue;
            }
            let (key, theirs, _) = self.grid.across(node.key, side);
            let Some(other) = self.tiles.get(&key) else {
                visit(Node {
                    key,
                    number: UNKNOWN,
                });
                continue;
            };
            if let Some(held) = held {
                let joins = &held.across[side];
                let from = joins.partition_point(|&(own, _)| own < node.number);
                let own = joins[from..]
                    .iter()
                    .take_while(|&&(own, _)| own == node.number);
                own.for_each(|&(_, number)| visit(Node { key, number }));
            } else {
                let boxes = other.tile.boxes.iter().enumerate();
                let meets = boxes.filter(|(_, it)| it.along(theirs).is_some());
                meets.for_each(|(number, _)| {
                    let number = number as u16;
                    visit(Node { key, number });
                });
            }
        }
    }

    /// The tile and the column that a point of a map is in, on the map beside
    /// it where it is past the edge of its own.
    fn column(&self, map: DVec3) -> (TileKey, usize) {
        let (mut key, mut map) = (TileKey::at(&self.grid, map), map);
        if !self.grid.has(key) {
            map = self.grid.to_map(self.grid.to_space(map));
            key = TileKey::at(&self.grid, map);
        }
        let local = (map - key.origin(&self.grid)) / f64::from(self.grid.cell);
        let whole = |along: f64| (along.max(0.0) as usize).min(SIDE - 1);
        (key, whole(local.z) * SIDE + whole(local.x))
    }

    fn rises(&self, height: f64) -> f64 {
        height / f64::from(self.grid.rise)
    }

    /// Whether the middle of a body fits at `at`, in space. `None` where
    /// nothing is known.
    pub fn is_open(&self, at: DVec3) -> Option<bool> {
        let at = self.grid.to_map(at);
        let (key, column) = self.column(at);
        let tile = self.tile(key)?;
        let height = self.rises(at.y);
        Some(holds(tile.of(column), [height; 2]))
    }

    /// The place in the column of a point of a map that is nearest to it and
    /// open, in space and no further off than `reach`, with the box it is in or
    /// next to.
    fn node_at(&self, map: DVec3, reach: f64) -> Option<(Node, DVec3)> {
        let (key, column) = self.column(map);
        let Some(tile) = self.tile(key) else {
            let number = UNKNOWN;
            return Some((Node { key, number }, self.grid.to_space(map)));
        };
        let height = self.rises(map.y);
        let within = |low: i32, high: i32, at: f64| at.clamp(low.into(), high.into());
        let open = tile.of(column).iter();
        let open = open.map(|run| within(run[0], run[1], height));
        let place = open.min_by(|a, b| (a - height).abs().total_cmp(&(b - height).abs()))?;
        // Boxes leave out a bit here and there.
        let boxes = (0..).zip(&tile.boxes).filter(|(_, it)| it.holds(column));
        let off = boxes.map(|(number, it)| {
            let off = (within(it.low[1], it.high[1], place) - place).abs();
            (number, off)
        });
        let (number, _) = off.min_by(|a, b| a.1.total_cmp(&b.1))?;
        let there = map.with_y(place * f64::from(self.grid.rise));
        let is_near = (there.y - map.y).abs() <= reach;
        is_near.then(|| (Node { key, number }, self.grid.to_space(there)))
    }

    /// The place in space nearest to `at` where the middle of a body fits,
    /// `reach` metres away at most.
    pub fn nearest(&self, at: DVec3, reach: f64) -> Option<DVec3> {
        self.nearest_node(at, reach).map(|(_, there)| there)
    }

    pub(super) fn nearest_node(&self, at: DVec3, reach: f64) -> Option<(Node, DVec3)> {
        let map = self.grid.to_map(at);
        if let Some((node, _)) = self.node_at(map, 0.0) {
            return Some((node, at));
        }
        let cell = f64::from(self.grid.cell);
        let rings = (reach / cell).ceil() as i32;
        let mut best: Option<(f64, (Node, DVec3))> = None;
        for ring in 0..=rings {
            // What is further out is further off.
            let least = f64::from(ring - 1) * cell;
            if best.as_ref().is_some_and(|(off, _)| *off <= least) {
                break;
            }
            for (x, z) in around(ring) {
                let beside = map + DVec3::new(f64::from(x), 0.0, f64::from(z)) * cell;
                let Some((node, there)) = self.node_at(beside, reach) else {
                    continue;
                };
                let off = there.distance(at);
                if off <= reach && best.as_ref().is_none_or(|(least, _)| off < *least) {
                    best = Some((off, (node, there)));
                }
            }
        }
        best.map(|(_, found)| found)
    }

    /// How far of the way from `from` to `to`, in space, is open, from 0 to 1.
    /// What is not known is.
    pub fn open_until(&self, from: DVec3, to: DVec3) -> f64 {
        let Some(ball) = &self.grid.ball else {
            return self.open_on_map(from, to);
        };
        // Straight on the map is not quite straight on the ball, so it goes in
        // parts too short to tell.
        let bend = f64::from(self.grid.rise) * BEND;
        let part = (8.0 * ball.radius * bend).sqrt().min(self.grid.tile_size());
        let parts = (self.grid.around_to(from, to) / part).ceil().max(1.0);
        let mut here = self.grid.to_map(from);
        for number in 0..parts as u32 {
            let next = f64::from(number + 1) / parts;
            let next = self.grid.between(from, to, next);
            let open = match self.grid.beside(here, next) {
                Some(there) => self.open_on_map(here, there),
                None => 1.0,
            };
            if open < 1.0 {
                return (f64::from(number) + open) / parts;
            }
            here = self.grid.to_map(next);
        }
        1.0
    }

    /// The same between two points of a map.
    fn open_on_map(&self, from: DVec3, to: DVec3) -> f64 {
        let cell = f64::from(self.grid.cell);
        let way = to - from;
        // From 0 to 1, where it comes to the side of a column or of a square of
        // `size` of them.
        let side = |from: f64, way: f64, done: f64, size: f64| {
            if way == 0.0 {
                return f64::INFINITY;
            }
            let at = (from + way * done) / (cell * size);
            // Not the side it is on already.
            let next = if way > 0.0 {
                (at + HAIR).floor() + 1.0
            } else {
                (at - HAIR).ceil() - 1.0
            };
            (next * cell * size - from) / way
        };
        let ahead = |done: f64, size: f64| {
            let end = side(from.x, way.x, done, size).min(side(from.z, way.z, done, size));
            end.min(1.0)
        };
        let mut done = 0.0;
        let mut last: Option<(TileKey, Option<&Arc<OpenTile>>)> = None;
        while done < 1.0 {
            let end = ahead(done, 1.0);
            // A place on the side of a column is in the one it goes through.
            let (key, column) = self.column(from + way * ((done + end) * 0.5));
            let tile = match last {
                Some((same, tile)) if same == key => tile,
                _ => self.tile(key),
            };
            last = Some((key, tile));
            let Some(tile) = tile else {
                done = ahead(done, SIDE as f64);
                continue;
            };
            let height = |done: f64| self.rises(from.y + way.y * done);
            let far = ahead(done, SQUARE as f64);
            if height(done).min(height(far)) >= f64::from(tile.sky(column)) {
                done = far;
                continue;
            }
            let (a, b) = (height(done), height(end));
            let open = tile.of(column);
            if !holds(open, [a.min(b), a.max(b)]) {
                let Some(run) = open.iter().find(|run| holds(&[**run], [a; 2])) else {
                    return done;
                };
                // It leaves the open through its top or its bottom.
                let edge = f64::from(if b > a { run[1] } else { run[0] });
                return done + (end - done) * ((edge - a) / (b - a)).clamp(0.0, 1.0);
            }
            done = end;
        }
        1.0
    }

    pub fn is_clear(&self, from: DVec3, to: DVec3) -> bool {
        self.open_until(from, to) >= 1.0
    }

    /// The tiles that a way goes over and that are not there.
    pub fn lacks(&self, points: &[DVec3]) -> Vec<TileKey> {
        let mut lacks = Vec::new();
        let step = self.grid.tile_size() * 0.25;
        for pair in points.windows(2) {
            let steps = (self.grid.distance(pair[0], pair[1]) / step)
                .ceil()
                .max(1.0) as u32;
            for at in 0..=steps {
                let share = f64::from(at) / f64::from(steps);
                let at = self.grid.between(pair[0], pair[1], share);
                let (key, _) = self.column(self.grid.to_map(at));
                if !self.tiles.contains_key(&key) && !lacks.contains(&key) {
                    lacks.push(key);
                }
            }
        }
        lacks
    }
}

/// The steps from a place to those that are `ring` of them away.
fn around(ring: i32) -> impl Iterator<Item = (i32, i32)> {
    let all = (-ring..=ring).flat_map(move |z| (-ring..=ring).map(move |x| (x, z)));
    all.filter(move |(x, z)| x.abs().max(z.abs()) == ring)
}

/// A height that is this near to an end is within, rises: what comes off a
/// box's side is rounded.
const HAIR: f64 = 1e-6;

/// How far a line may be off its way round a ball, rises.
const BEND: f64 = 0.25;

/// Whether one of `open` has all between two heights.
fn holds(open: &[Run], heights: [f64; 2]) -> bool {
    let hair = HAIR * (1.0 + heights[1].abs());
    open.iter()
        .any(|run| f64::from(run[0]) <= heights[0] + hair && heights[1] - hair <= f64::from(run[1]))
}

/// The boxes of a tile that share a side with one of another, each tile with
/// the side of it where they meet; `turned` when they count the other way along
/// it.
fn joined([one, other]: [(&OpenTile, usize); 2], turned: bool) -> Vec<(u16, u16)> {
    let at_side = |(tile, side): (&OpenTile, usize)| -> Vec<(u16, OpenBox, [i32; 2])> {
        let boxes = (0..).zip(tile.boxes.iter().copied());
        let along = boxes.map(|(number, it)| Some((number, it, it.along(side)?)));
        along.flatten().collect()
    };
    let mut there = at_side(other);
    if turned {
        let ends = SIDE as i32;
        there
            .iter_mut()
            .for_each(|(.., [low, high])| (*low, *high) = (ends - *high, ends - *low));
    }
    let mut joins = Vec::new();
    for (a, it, along) in at_side(one) {
        let meets = |(_, beside, theirs): &&(u16, OpenBox, [i32; 2])| {
            along[0] < theirs[1]
                && theirs[0] < along[1]
                && it.low[1] < beside.high[1]
                && beside.low[1] < it.high[1]
        };
        joins.extend(there.iter().filter(meets).map(|&(b, ..)| (a, b)));
    }
    joins.sort_unstable();
    joins
}
