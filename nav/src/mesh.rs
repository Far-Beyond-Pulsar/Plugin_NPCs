//! The tiles that are loaded, joined where they meet.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use glam::{DVec2, DVec3, Vec2, Vec3};

use crate::body::{Grid, TILE_CELLS};
use crate::build::first_hit;
use crate::islands::Parts;
use crate::path::Costs;
use crate::tile::{NO_POLYGON, Polygon, Tile, TileKey};

/// A polygon of a loaded tile. It stops being valid when its tile is
/// replaced or unloaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PolygonId {
    pub(crate) slot: u32,
    revision: u32,
    pub(crate) polygon: u16,
}

/// A point on the navmesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub polygon: PolygonId,
    /// On the map of its tile ([`crate::ball`]).
    pub point: DVec3,
}

/// A way across a gap: a jump, a ladder, a door.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing {
    /// The caller's name for it; a path says which it takes.
    pub id: u64,
    /// In space, as `to` is.
    pub from: DVec3,
    pub to: DVec3,
    pub both_ways: bool,
    /// Metres of plain ground it is worth.
    pub cost: f32,
}

/// The way out of a polygon into another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    pub to: PolygonId,
    /// The two ends of the opening on the map it leaves from; for a crossing,
    /// where it starts and lands.
    pub opening: [DVec3; 2],
    pub crossing: Option<(u64, f32)>,
}

pub(crate) struct Loaded {
    key: TileKey,
    pub tile: Arc<Tile>,
    origin: DVec3,
    /// Ways into other tiles and crossings, by polygon.
    pub links: Vec<Vec<Link>>,
    pub parts: Parts,
}

/// How far a crossing's end may be from the ground it stands on, metres.
const CROSSING_REACH: f64 = 0.75;

pub struct Navmesh {
    grid: Grid,
    /// What each kind of ground costs those who walk here.
    costs: Costs,
    pub(crate) slots: Vec<(u32, Option<Loaded>)>,
    /// Slots with nothing in them.
    free: Vec<u32>,
    index: HashMap<TileKey, u32>,
    crossings: Vec<Crossing>,
    revision: u64,
    /// The revision the islands were found at.
    pub(crate) settled: u64,
    /// Slots whose links changed since.
    pub(crate) loose: BTreeSet<u32>,
}

impl Navmesh {
    pub fn new(grid: Grid, costs: Costs) -> Self {
        Self {
            grid,
            costs,
            slots: Vec::new(),
            free: Vec::new(),
            index: HashMap::new(),
            crossings: Vec::new(),
            revision: 0,
            settled: 0,
            loose: BTreeSet::new(),
        }
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// What the ground costs from now on.
    pub fn set_costs(&mut self, costs: &Costs) {
        if self.costs == *costs {
            return;
        }
        self.costs = costs.clone();
        self.revision += 1;
        for (slot, (_, loaded)) in (0..).zip(&mut self.slots) {
            if let Some(loaded) = loaded {
                loaded.parts = Parts::new(&loaded.tile, costs);
                self.loose.insert(slot);
            }
        }
    }

    pub fn costs(&self) -> &Costs {
        &self.costs
    }

    /// Changes whenever the walkable surface does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn tiles(&self) -> impl Iterator<Item = (TileKey, &Arc<Tile>)> {
        self.slots
            .iter()
            .filter_map(|(_, loaded)| loaded.as_ref().map(|l| (l.key, &l.tile)))
    }

    pub fn tile(&self, key: TileKey) -> Option<&Arc<Tile>> {
        self.loaded(*self.index.get(&key)?)
            .map(|loaded| &loaded.tile)
    }

    /// Put `tile` at `key` in place of what is there; `None` takes it out.
    pub fn set_tile(&mut self, key: TileKey, tile: Option<Arc<Tile>>) {
        let known = self.index.get(&key).copied();
        if known.is_none() && tile.is_none() {
            return;
        }
        self.revision += 1;
        if let Some(slot) = known {
            self.forget(slot);
        }
        let Some(tile) = tile else { return };
        let slot = self
            .free
            .pop()
            .map_or(self.slots.len(), |slot| slot as usize);
        if slot == self.slots.len() {
            self.slots.push((0, None));
        }
        let links = vec![Vec::new(); tile.polygons.len()];
        let parts = Parts::new(&tile, &self.costs);
        let origin = tile.origin(&self.grid, key);
        self.slots[slot].1 = Some(Loaded {
            key,
            tile,
            origin,
            links,
            parts,
        });
        self.index.insert(key, slot as u32);
        for side in 0..4 {
            let (other, theirs, turned) = self.grid.across(key, side);
            if let Some(&other) = self.index.get(&other) {
                self.join(slot as u32, side, other, theirs, turned);
            }
        }
        self.connect_crossings(Some(key));
    }

    /// Every crossing of the level, in place of the ones before.
    pub fn set_crossings(&mut self, crossings: Vec<Crossing>) {
        if self.crossings == crossings {
            return;
        }
        self.crossings = crossings;
        self.revision += 1;
        for (slot, (_, loaded)) in self.slots.iter_mut().enumerate() {
            let links = loaded.iter_mut().flat_map(|loaded| &mut loaded.links);
            for links in links.filter(|links| links.iter().any(|link| link.crossing.is_some())) {
                links.retain(|link| link.crossing.is_none());
                self.loose.insert(slot as u32);
            }
        }
        self.connect_crossings(None);
    }

    pub fn has_crossing(&self, id: u64) -> bool {
        self.crossings.iter().any(|crossing| crossing.id == id)
    }

    pub(crate) fn slot(&self, key: TileKey) -> Option<u32> {
        self.index.get(&key).copied()
    }

    pub(crate) fn loaded(&self, slot: u32) -> Option<&Loaded> {
        self.slots.get(slot as usize)?.1.as_ref()
    }

    pub(crate) fn id(&self, slot: u32, polygon: u16) -> PolygonId {
        PolygonId {
            slot,
            revision: self.slots[slot as usize].0,
            polygon,
        }
    }

    fn resolve(&self, id: PolygonId) -> Option<(&Loaded, &Polygon)> {
        let (revision, loaded) = self.slots.get(id.slot as usize)?;
        let loaded = loaded.as_ref().filter(|_| *revision == id.revision)?;
        Some((loaded, loaded.tile.polygons.get(usize::from(id.polygon))?))
    }

    pub fn is_valid(&self, id: PolygonId) -> bool {
        self.resolve(id).is_some()
    }

    fn forget(&mut self, slot: u32) {
        let (revision, loaded) = &mut self.slots[slot as usize];
        *revision += 1;
        let Some(gone) = loaded.take() else { return };
        self.index.remove(&gone.key);
        self.free.push(slot);
        // Crossings that led here from further away stay, and lead nowhere
        // (`links`), until they are connected again.
        for side in 0..4 {
            let (other, ..) = self.grid.across(gone.key, side);
            self.unlink(other, |link| link.to.slot == slot);
        }
    }

    fn unlink(&mut self, key: TileKey, gone: impl Fn(&Link) -> bool) {
        let Some(&slot) = self.index.get(&key) else {
            return;
        };
        self.loose.insert(slot);
        if let Some(loaded) = &mut self.slots[slot as usize].1 {
            loaded
                .links
                .iter_mut()
                .for_each(|links| links.retain(|link| !gone(link)));
        }
    }

    /// The edges of a tile that lie on `side`: polygon, whether it runs
    /// towards higher cells, its span in cells and the height at both ends.
    fn edges_on(loaded: &Loaded, side: usize) -> Vec<(u16, bool, [u16; 2], [f32; 2])> {
        let tile = &loaded.tile;
        let (across, along) = if side < 2 { (0, 2) } else { (2, 0) };
        let at = if side % 2 == 1 { TILE_CELLS } else { 0 };
        let mut edges = Vec::new();
        for (index, polygon) in tile.polygons.iter().enumerate() {
            let corners = tile.corners_of(polygon);
            for (i, &corner) in corners.iter().enumerate() {
                let a = tile.vertices[usize::from(corner)];
                let b = tile.vertices[usize::from(corners[(i + 1) % corners.len()])];
                if a[across] != at || b[across] != at || a[along] == b[along] {
                    continue;
                }
                let up = a[along] < b[along];
                let (low, high) = if up { (a, b) } else { (b, a) };
                let height = |v: [u16; 3]| tile.base as f32 + f32::from(v[1]);
                edges.push((
                    index as u16,
                    up,
                    [low[along], high[along]],
                    [height(low), height(high)],
                ));
            }
        }
        edges
    }

    /// Link two tiles where both have ground at the same height. An edge on
    /// the border alone is not enough: a wall may run exactly along it.
    /// `turned`: cells along the other one's side count the other way.
    fn join(&mut self, slot: u32, side: usize, other: u32, their_side: usize, turned: bool) {
        let (Some(here), Some(there)) = (self.loaded(slot), self.loaded(other)) else {
            return;
        };
        let (cell, rise) = (f64::from(self.grid.cell), f64::from(self.grid.rise));
        // A height at a cell of a tile's side, on its map.
        let point = |key: TileKey, side: usize, along: f64, height: f32| {
            let across = if side % 2 == 1 {
                self.grid.tile_size()
            } else {
                0.0
            };
            let (x, z) = if side < 2 {
                (across, along)
            } else {
                (along, across)
            };
            key.origin(&self.grid) + DVec3::new(x, f64::from(height) * rise, z)
        };
        let mut found = Vec::new();
        let mut theirs = Self::edges_on(there, their_side);
        if turned {
            for (_, up, span, heights) in &mut theirs {
                *up = !*up;
                *span = [TILE_CELLS - span[1], TILE_CELLS - span[0]];
                heights.reverse();
            }
        }
        for (mine, up, span, heights) in Self::edges_on(here, side) {
            for &(their, their_up, their_span, their_heights) in &theirs {
                let (low, high) = (span[0].max(their_span[0]), span[1].min(their_span[1]));
                if low >= high {
                    continue;
                }
                let at = |span: [u16; 2], heights: [f32; 2], cell: f32| {
                    let t = (cell - f32::from(span[0])) / f32::from(span[1] - span[0]);
                    heights[0] + (heights[1] - heights[0]) * t
                };
                let middle = (f32::from(low) + f32::from(high)) * 0.5;
                let gap = at(span, heights, middle) - at(their_span, their_heights, middle);
                if gap.abs() > f32::from(self.grid.step.max(1)) {
                    continue;
                }
                // The same opening on the map of whoever leaves by it.
                let ends = |theirs: bool, up: bool| {
                    let mut ends = [low, high].map(|c| {
                        let height = at(span, heights, f32::from(c));
                        let (key, side) = if theirs {
                            (there.key, their_side)
                        } else {
                            (here.key, side)
                        };
                        let c = if theirs && turned { TILE_CELLS - c } else { c };
                        point(key, side, f64::from(c) * cell, height)
                    });
                    if !up {
                        ends.reverse();
                    }
                    ends
                };
                found.push((slot, mine, other, their, ends(false, up)));
                found.push((other, their, slot, mine, ends(true, their_up)));
            }
        }
        for (from, polygon, to, target, opening) in found {
            let link = Link {
                to: self.id(to, target),
                opening,
                crossing: None,
            };
            if let Some(loaded) = &mut self.slots[from as usize].1 {
                loaded.links[usize::from(polygon)].push(link);
                self.loose.insert(from);
            }
        }
    }

    /// Attach the crossings that have an end near `changed`, or all of them.
    fn connect_crossings(&mut self, changed: Option<TileKey>) {
        let near = |point: DVec3| {
            changed.is_none_or(|key| self.keys_around(point).any(|around| around == key))
        };
        let affected: Vec<Crossing> = self
            .crossings
            .iter()
            .filter(|c| near(c.from) || near(c.to))
            .copied()
            .collect();
        for crossing in affected {
            for end in [crossing.from, crossing.to] {
                let around: Vec<TileKey> = self.keys_around(end).collect();
                for key in around {
                    self.unlink(key, |link| {
                        link.crossing.is_some_and(|(id, _)| id == crossing.id)
                    });
                }
            }
            let ground = |point| {
                self.nearest(
                    self.grid.to_map(point),
                    CROSSING_REACH,
                    CROSSING_REACH + f64::from(self.grid.step) * f64::from(self.grid.rise),
                )
            };
            let (Some(from), Some(to)) = (ground(crossing.from), ground(crossing.to)) else {
                continue;
            };
            let mut attach = |from: Place, to: Place| {
                let link = Link {
                    to: to.polygon,
                    opening: [from.point, to.point],
                    crossing: Some((crossing.id, crossing.cost)),
                };
                if let Some(loaded) = &mut self.slots[from.polygon.slot as usize].1 {
                    loaded.links[usize::from(from.polygon.polygon)].push(link);
                    self.loose.insert(from.polygon.slot);
                }
            };
            attach(from, to);
            if crossing.both_ways {
                attach(to, from);
            }
        }
    }

    /// The tile a point in space is on, and those around it.
    fn keys_around(&self, point: DVec3) -> impl Iterator<Item = TileKey> + use<> {
        let maps = self
            .grid
            .maps(self.grid.to_map(point), self.grid.tile_size());
        let grid = self.grid;
        maps.flat_map(move |map| {
            let at = TileKey::at(&grid, map);
            (-1..=1).flat_map(move |z| {
                (-1..=1).map(move |x| TileKey {
                    x: at.x + x,
                    z: at.z + z,
                })
            })
        })
    }

    pub fn ground(&self, id: PolygonId) -> Option<u8> {
        self.resolve(id).map(|(_, polygon)| polygon.ground)
    }

    /// The ways out of a polygon.
    pub(crate) fn links(&self, id: PolygonId) -> impl Iterator<Item = Link> + '_ {
        let found = self.resolve(id);
        let inside = found.into_iter().flat_map(move |(loaded, polygon)| {
            let corners = loaded.tile.corners_of(polygon);
            let point =
                move |corner: u16| loaded.origin + loaded.tile.local(&self.grid, corner).as_dvec3();
            loaded
                .tile
                .neighbours_of(polygon)
                .iter()
                .enumerate()
                .filter(|(_, n)| **n != NO_POLYGON)
                .map(move |(i, &neighbour)| Link {
                    to: PolygonId {
                        polygon: neighbour,
                        ..id
                    },
                    opening: [point(corners[i]), point(corners[(i + 1) % corners.len()])],
                    crossing: None,
                })
        });
        inside.chain(self.outside(id))
    }

    /// Those into other tiles, and by crossings.
    pub(crate) fn outside(&self, id: PolygonId) -> impl Iterator<Item = Link> + '_ {
        let found = self.resolve(id).into_iter();
        found
            .flat_map(move |(loaded, _)| loaded.links[usize::from(id.polygon)].iter().copied())
            .filter(|link| self.is_valid(link.to))
    }

    /// Whether two polygons are on the same map.
    pub(crate) fn is_one_map(&self, a: PolygonId, b: PolygonId) -> bool {
        let origin = |id: PolygonId| self.loaded(id.slot).map(|loaded| loaded.origin);
        self.grid.ball.is_none()
            || matches!((origin(a), origin(b)), (Some(a), Some(b)) if self.grid.is_one_map(a, b))
    }

    /// A point of the map `id` is not on, on the map it is on.
    pub(crate) fn carry(&self, id: PolygonId, at: DVec2) -> DVec2 {
        match self.loaded(id.slot) {
            Some(loaded) if self.grid.ball.is_some() => {
                flat(self.grid.carry(loaded.origin, DVec3::new(at.x, 0.0, at.y)))
            }
            _ => at,
        }
    }

    /// The middle of a polygon's corners.
    pub(crate) fn centre(&self, id: PolygonId) -> Option<DVec3> {
        let (loaded, polygon) = self.resolve(id)?;
        let corners = loaded.tile.corners_of(polygon);
        let sum: Vec3 = corners
            .iter()
            .map(|&c| loaded.tile.local(&self.grid, c))
            .sum();
        Some(loaded.origin + (sum / corners.len() as f32).as_dvec3())
    }

    /// A polygon's edges seen from above, and the polygon of its tile behind
    /// each.
    pub(crate) fn edges(
        &self,
        id: PolygonId,
    ) -> impl Iterator<Item = ([DVec2; 2], Option<PolygonId>)> + Clone + '_ {
        let found = self.resolve(id).into_iter();
        found.flat_map(move |(loaded, polygon)| {
            let corners = loaded.tile.corners_of(polygon);
            let point = move |corner: u16| {
                flat(loaded.origin + loaded.tile.local(&self.grid, corner).as_dvec3())
            };
            let behind = loaded.tile.neighbours_of(polygon).iter().enumerate();
            behind.map(move |(i, &behind)| {
                let edge = [corners[i], corners[(i + 1) % corners.len()]].map(point);
                let behind = (behind != NO_POLYGON).then_some(PolygonId {
                    polygon: behind,
                    ..id
                });
                (edge, behind)
            })
        })
    }

    /// Whether `at` is over a polygon, seen from above.
    pub(crate) fn is_over(&self, id: PolygonId, at: DVec2) -> bool {
        self.resolve(id).is_some_and(|(loaded, polygon)| {
            let local = (at - flat(loaded.origin)).as_vec2();
            is_inside(&loaded.tile, &self.grid, polygon, local)
        })
    }

    /// The point of a polygon's ground nearest `to`, both in space.
    pub(crate) fn nearest_on(&self, id: PolygonId, to: DVec3) -> Option<DVec3> {
        let middle = self.centre(id)?;
        // From round the ball no point of it is much nearer than another.
        let on = self.grid.beside(middle, to).unwrap_or(middle);
        self.on_polygon(id, flat(on))
            .map(|on| self.grid.to_space(on))
    }

    /// The point of a polygon's ground nearest `at`, on its map.
    pub(crate) fn on_polygon(&self, id: PolygonId, at: DVec2) -> Option<DVec3> {
        let (loaded, polygon) = self.resolve(id)?;
        let local = (at - flat(loaded.origin)).as_vec2();
        let on = closest_in(&loaded.tile, &self.grid, polygon, local);
        let height = height_on(&loaded.tile, &self.grid, polygon, on);
        Some(loaded.origin + Vec3::new(on.x, height, on.y).as_dvec3())
    }

    /// How far along the ray it first meets walkable ground, in lengths of
    /// `direction`. Both are in space.
    pub fn hit(&self, from: DVec3, direction: DVec3) -> Option<f64> {
        if self.grid.ball.is_some() {
            return self.hit_ball(from, direction);
        }
        let size = self.grid.tile_size();
        let tiles = self.slots.iter().filter_map(|(_, loaded)| loaded.as_ref());
        let hits = tiles.filter_map(|loaded| {
            // Only what the ray passes over or under.
            let (mut near, mut far) = (0.0f64, f64::INFINITY);
            for axis in [0, 2] {
                let (low, step) = (loaded.origin[axis] - from[axis], direction[axis]);
                if step == 0.0 {
                    if !(-size..=0.0).contains(&low) {
                        return None;
                    }
                    continue;
                }
                let (a, b) = (low / step, (low + size) / step);
                (near, far) = (near.max(a.min(b)), far.min(a.max(b)));
            }
            if near > far {
                return None;
            }
            let corner = |v: u32| Vec3::from_array(loaded.tile.surface[v as usize]).as_dvec3();
            let triangles = loaded.tile.triangles.iter().map(|t| t.map(corner));
            first_hit(triangles, from - loaded.origin, direction)
        });
        hits.reduce(f64::min)
    }

    fn hit_ball(&self, from: DVec3, direction: DVec3) -> Option<f64> {
        let tiles = self.slots.iter().filter_map(|(_, loaded)| loaded.as_ref());
        let hits = tiles.filter_map(|loaded| {
            let corner = |v: usize| {
                let local = Vec3::from_array(loaded.tile.surface[v]).as_dvec3();
                self.grid.to_space(loaded.origin + local)
            };
            // Only what the ray passes near.
            let count = loaded.tile.surface.len();
            let some = (0..count).step_by(1 + count / 8).map(corner);
            let middle = some.clone().sum::<DVec3>() / some.clone().count().max(1) as f64;
            let reach = some.map(|v| v.distance(middle)).fold(0.0, f64::max);
            let away = (middle - from).cross(direction).length() / direction.length();
            if away > reach + self.grid.tile_size() {
                return None;
            }
            let corners: Vec<DVec3> = (0..count).map(corner).collect();
            let triangles = loaded.tile.triangles.iter();
            let triangles = triangles.map(|t| t.map(|v| corners[v as usize]));
            first_hit(triangles, from, direction)
        });
        // Triangles are straight where the ground is round.
        let mut hit = hits.reduce(f64::min)?;
        for _ in 0..3 {
            let at = from + direction * hit;
            let map = self.grid.to_map(at);
            let Some(ground) = self.nearest(map, 0.5, self.grid.tile_size()) else {
                break;
            };
            let down = -direction.dot(at.normalize());
            if down > 0.1 * direction.length() {
                hit += (map.y - ground.point.y) / down;
            }
        }
        Some(hit)
    }

    /// The walkable point closest to `point`, at most `reach` metres away
    /// sideways and `rise` up or down. Both are on a map.
    pub fn nearest(&self, point: DVec3, reach: f64, rise: f64) -> Option<Place> {
        if self.grid.ball.is_none() {
            let found = self.nearest_on_map(point, reach, rise);
            return found.map(|(_, place)| place);
        }
        let maps = self.grid.maps(point, reach);
        let found = maps.filter_map(|point| self.nearest_on_map(point, reach, rise));
        found
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, place)| place)
    }

    /// The same on the one map `point` is on, and how far it is, squared.
    fn nearest_on_map(&self, point: DVec3, reach: f64, rise: f64) -> Option<(f64, Place)> {
        let edge = DVec3::new(reach, 0.0, reach);
        let (low, high) = (
            TileKey::at(&self.grid, point - edge),
            TileKey::at(&self.grid, point + edge),
        );
        let mut best: Option<(f64, Place)> = None;
        for z in low.z..=high.z {
            for x in low.x..=high.x {
                let Some(&slot) = self.index.get(&TileKey { x, z }) else {
                    continue;
                };
                let Some(loaded) = self.loaded(slot) else {
                    continue;
                };
                let local = (point - loaded.origin).as_vec3();
                for (index, polygon) in loaded.tile.polygons.iter().enumerate() {
                    let flat = closest_in(
                        &loaded.tile,
                        &self.grid,
                        polygon,
                        Vec2::new(local.x, local.z),
                    );
                    let aside = f64::from(flat.distance(Vec2::new(local.x, local.z)));
                    if aside > reach {
                        continue;
                    }
                    let height = height_on(&loaded.tile, &self.grid, polygon, flat);
                    let above = f64::from((height - local.y).abs());
                    if above > rise {
                        continue;
                    }
                    let distance = aside * aside + above * above;
                    if best.is_none_or(|(least, _)| distance < least) {
                        let found = loaded.origin + Vec3::new(flat.x, height, flat.y).as_dvec3();
                        best = Some((
                            distance,
                            Place {
                                polygon: self.id(slot, index as u16),
                                point: found,
                            },
                        ));
                    }
                }
            }
        }
        best
    }
}

/// The point of `polygon` closest to `to`, seen from above.
fn closest_in(tile: &Tile, grid: &Grid, polygon: &Polygon, to: Vec2) -> Vec2 {
    if is_inside(tile, grid, polygon, to) {
        return to;
    }
    let mut best = (f32::MAX, to);
    for [a, b] in sides(tile, grid, polygon) {
        let on = a
            + (b - a) * ((to - a).dot(b - a) / (b - a).length_squared().max(1e-12)).clamp(0.0, 1.0);
        let distance = on.distance_squared(to);
        if distance < best.0 {
            best = (distance, on);
        }
    }
    best.1
}

/// Whether a point seen from above is on one side of every edge.
fn is_inside(tile: &Tile, grid: &Grid, polygon: &Polygon, at: Vec2) -> bool {
    let (mut left, mut right) = (false, false);
    for [a, b] in sides(tile, grid, polygon) {
        let side = (b - a).perp_dot(at - a);
        left |= side > 0.0;
        right |= side < 0.0;
    }
    !(left && right)
}

/// A polygon's edges seen from above, from its tile's corner.
fn sides(tile: &Tile, grid: &Grid, polygon: &Polygon) -> impl Iterator<Item = [Vec2; 2]> {
    let corners = tile.corners_of(polygon);
    let at = |corner: u16| {
        let v = tile.local(grid, corner);
        Vec2::new(v.x, v.z)
    };
    let mut before = corners.last().map_or(Vec2::ZERO, |&last| at(last));
    corners.iter().map(move |&corner| {
        let from = std::mem::replace(&mut before, at(corner));
        [from, before]
    })
}

/// The ground's height at a point of `polygon`, from its tile's base.
fn height_on(tile: &Tile, grid: &Grid, polygon: &Polygon, at: Vec2) -> f32 {
    let mut nearest = (f32::MAX, 0.0);
    for triangle in tile.triangles_of(polygon) {
        let [a, b, c] = triangle.map(|v| Vec3::from_array(tile.surface[v as usize]));
        let flat = |v: Vec3| Vec2::new(v.x, v.z);
        let area = (flat(b) - flat(a)).perp_dot(flat(c) - flat(a));
        if area.abs() < 1e-9 {
            continue;
        }
        let u = (flat(b) - at).perp_dot(flat(c) - at) / area;
        let v = (flat(c) - at).perp_dot(flat(a) - at) / area;
        let w = 1.0 - u - v;
        // How far outside: the surface may miss the polygon's rim by a hair.
        let outside = -u.min(v).min(w);
        if outside < nearest.0 {
            let (u, v, w) = (u.max(0.0), v.max(0.0), w.max(0.0));
            nearest = (outside, (a.y * u + b.y * v + c.y * w) / (u + v + w));
        }
        if outside <= 0.0 {
            break;
        }
    }
    if nearest.0 < f32::MAX {
        return nearest.1;
    }
    let corners = tile.corners_of(polygon);
    corners.iter().map(|&c| tile.local(grid, c).y).sum::<f32>() / corners.len() as f32
}

pub(crate) fn flat(point: DVec3) -> DVec2 {
    DVec2::new(point.x, point.z)
}
