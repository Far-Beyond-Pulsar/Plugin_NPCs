//! Which ground hangs together: whether there is any way from here to there
//! is known before it is looked for.

use std::collections::HashSet;

use glam::DVec3;

use crate::mesh::{Navmesh, Place, PolygonId};
use crate::path::Costs;
use crate::tile::{NO_POLYGON, Tile, TileKey, room};

/// The parts of a tile, each hanging together inside it, and the island each
/// belongs to.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    /// By polygon.
    of: Vec<u16>,
    /// By part; islands with different numbers are apart.
    islands: Vec<u32>,
    ties: Vec<Tie>,
}

/// A part of a tile leads to one of another tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Tie {
    part: u16,
    slot: u32,
    to: u16,
}

impl Parts {
    pub fn new(tile: &Tile, costs: &Costs) -> Self {
        let walked = |index: usize| costs.of(tile.polygons[index].ground).is_finite();
        let mut of = vec![u16::MAX; tile.polygons.len()];
        let (mut count, mut todo) = (0, Vec::new());
        for first in 0..of.len() {
            if of[first] != u16::MAX {
                continue;
            }
            of[first] = count;
            todo.push(first);
            while let Some(index) = todo.pop().filter(|&index| walked(index)) {
                for &next in tile.neighbours_of(&tile.polygons[index]) {
                    let to = usize::from(next);
                    if next != NO_POLYGON && of[to] == u16::MAX && walked(to) {
                        of[to] = count;
                        todo.push(to);
                    }
                }
            }
            count += 1;
        }
        Self {
            of,
            islands: vec![0; usize::from(count)],
            ties: Vec::new(),
        }
    }

    /// The heap memory they hold.
    pub fn bytes(&self) -> usize {
        room(&self.of) + room(&self.islands) + room(&self.ties)
    }
}

/// Numbers that were found to mean the same.
struct Same(Vec<u32>);

impl Same {
    fn first(&mut self, mut at: u32) -> u32 {
        while self.0[at as usize] != at {
            self.0[at as usize] = self.0[self.0[at as usize] as usize];
            at = self.0[at as usize];
        }
        at
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.first(a), self.first(b));
        self.0[a.max(b) as usize] = a.min(b);
    }
}

impl Navmesh {
    /// Find the islands again when the ground changed since. Until then a
    /// search for a way that is not there looks at everything.
    pub fn settle(&mut self) {
        if self.is_settled() {
            return;
        }
        while let Some(slot) = self.loose.pop_first() {
            let ties = self.ties_of(slot);
            if let Some(loaded) = &mut self.slots[slot as usize].1 {
                loaded.parts.ties = ties;
            }
        }
        let mut firsts = Vec::with_capacity(self.slots.len());
        let mut count = 0;
        for (_, loaded) in &self.slots {
            firsts.push(count);
            count += loaded.as_ref().map_or(0, |l| l.parts.islands.len() as u32);
        }
        let mut same = Same((0..count).collect());
        for ((_, loaded), first) in self.slots.iter().zip(&firsts) {
            for tie in loaded.iter().flat_map(|loaded| &loaded.parts.ties) {
                // Where a crossing led may be gone.
                if self
                    .loaded(tie.slot)
                    .is_some_and(|l| tie.to < l.parts.islands.len() as u16)
                {
                    same.join(
                        first + u32::from(tie.part),
                        firsts[tie.slot as usize] + u32::from(tie.to),
                    );
                }
            }
        }
        for ((_, loaded), first) in self.slots.iter_mut().zip(firsts) {
            let islands = loaded.iter_mut().flat_map(|l| &mut l.parts.islands);
            for (island, part) in islands.zip(first..) {
                *island = same.first(part);
            }
        }
        self.settled = self.revision();
    }

    /// The parts of other tiles that those of a tile lead to.
    fn ties_of(&self, slot: u32) -> Vec<Tie> {
        let mut ties = Vec::new();
        let Some(loaded) = self.loaded(slot) else {
            return ties;
        };
        let walked = |id| {
            let ground = self.ground(id);
            ground.is_some_and(|ground| self.costs().of(ground).is_finite())
        };
        for polygon in 0..loaded.tile.polygons.len() as u16 {
            for link in loaded.links.of(polygon) {
                // A border is told of from both sides.
                if link.crossing.is_none() && link.to.slot < slot
                    || !walked(link.to)
                    || !walked(self.id(slot, polygon))
                {
                    continue;
                }
                let part =
                    |slot, polygon: u16| Some(self.loaded(slot)?.parts.of[usize::from(polygon)]);
                let to = part(link.to.slot, link.to.polygon);
                ties.extend(to.map(|to| Tie {
                    part: loaded.parts.of[usize::from(polygon)],
                    slot: link.to.slot,
                    to,
                }));
            }
        }
        ties.sort_unstable();
        ties.dedup();
        ties
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.settled == self.revision()
    }

    /// The island a polygon is on. Crossings count both ways, so there may be
    /// no way across one's own.
    fn island(&self, id: PolygonId) -> Option<u32> {
        let parts = &self.loaded(id.slot).filter(|_| self.is_valid(id))?.parts;
        let part = parts.of.get(usize::from(id.polygon))?;
        parts.islands.get(usize::from(*part)).copied()
    }

    /// Whether there is ground, or a crossing, all the way from one to the
    /// other. While the ground is still being joined up it says there is.
    pub fn is_joined(&self, from: Place, to: Place) -> bool {
        !self.is_settled() || self.island(from.polygon) == self.island(to.polygon)
    }

    /// The place closest to `goal` on the island of `start`, when `goal` is
    /// on another.
    pub(crate) fn instead_of(&self, goal: Place, start: Place) -> Option<Place> {
        if !self.is_settled() {
            return None;
        }
        let island = self.island(start.polygon)?;
        if self.island(goal.polygon)? == island {
            return None;
        }
        let grid = self.grid();
        let to = grid.to_space(goal.point);
        let away = |place: Place| grid.to_space(place.point).distance_squared(to);
        let mut best = (start, away(start));
        let look = |key: TileKey, best: &mut (Place, f64)| {
            if let Some(place) = self.closest_in_tile(key, island, to) {
                let away = away(place);
                if away < best.1 {
                    *best = (place, away);
                }
            }
        };
        let middle = TileKey::at(grid, goal.point);
        if grid.ball.is_some() {
            // Ring by ring over the edges of the faces.
            let (mut known, mut ring) = (HashSet::from([middle]), vec![middle]);
            // Corner to corner across the narrowest tile.
            let least = grid.tile_size() * 0.4;
            let mut near = 0.0;
            while !ring.is_empty() && near * near < best.1 {
                ring.iter().for_each(|&key| look(key, &mut best));
                let beside = ring
                    .iter()
                    .flat_map(|&key| (0..4).map(move |side| grid.across(key, side).0));
                ring = beside.filter(|&key| known.insert(key)).collect();
                near += if near == 0.0 { 1e-3 } else { least };
            }
            return Some(best.0);
        }
        for ring in 0.. {
            // Whatever is in it is at least this far.
            let near = f64::from(ring - 1).max(0.0) * grid.tile_size();
            if near * near >= best.1 {
                break;
            }
            around(middle, ring).for_each(|key| look(key, &mut best));
        }
        Some(best.0)
    }

    fn closest_in_tile(&self, key: TileKey, island: u32, to: DVec3) -> Option<Place> {
        let slot = self.slot(key)?;
        let parts = &self.loaded(slot)?.parts;
        if !parts.islands.contains(&island) {
            return None;
        }
        let on = parts
            .of
            .iter()
            .enumerate()
            .filter(|(_, part)| parts.islands[usize::from(**part)] == island);
        on.filter_map(|(index, _)| {
            let polygon = self.id(slot, index as u16);
            let on = self.nearest_on(polygon, to)?;
            Some((polygon, on.distance_squared(to), on))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .and_then(|(polygon, _, on)| {
            let point = self.grid().beside(self.centre(polygon)?, on)?;
            Some(Place { polygon, point })
        })
    }
}

/// The tiles `ring` away from `middle`, sideways or diagonally.
fn around(middle: TileKey, ring: i32) -> impl Iterator<Item = TileKey> {
    (-ring..=ring).flat_map(move |z| {
        let whole = z.abs() == ring;
        let step = if whole { 1 } else { (2 * ring).max(1) };
        (-ring..=ring).step_by(step as usize).map(move |x| TileKey {
            x: middle.x + x,
            z: middle.z + z,
        })
    })
}
