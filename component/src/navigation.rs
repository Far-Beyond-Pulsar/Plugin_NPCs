//! A level's navigation: one navmesh for each of the project's bodies, made
//! of the built tiles with the level's areas cut into them.
//!
//! It lives in the `World`, on one of the level's navmesh components, so
//! whoever has the world has it ([`of`]). [`follow`] keeps it matching the
//! level: every frame of a game, and of the editor.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Instant;

use glam::{DMat4, DVec2, DVec3};
use npcs_nav::build::{self, Area, AreaKind};
use npcs_nav::file::Reader;
use npcs_nav::mesh::Crossing;
use npcs_nav::sight::{Screen, Screens};
use npcs_nav::tile::SWUM;
use npcs_nav::{Body, Grid, Navmesh, Path as Route, PathProblem, Place, Search, Tile, TileKey};
use parking_lot::{Mutex, RwLock};
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Placement;

use crate::budget::Part;
use crate::build::FAR_TO_GO;
use crate::components::{NavAreaComponent, NavAreaShape, NavLinkComponent, NavmeshComponent};
use crate::open::{Open, tiles};
use crate::planets::{Ground, Planets};
use crate::saved::Saved;
use crate::types::{InWater, NavTypes};

/// Tiles read from a file that one frame puts in place.
pub(crate) const PLACED_PER_FRAME: usize = 256;

/// How far off the navmesh the two ends of a route may be, metres.
pub const REACH: f64 = 2.0;

/// The navigation, on an entity of the level it belongs to.
pub struct NavigationHere(pub Arc<RwLock<Navigation>>);

/// `world`'s navigation; `None` while no level has a navmesh or anyone who flies
/// or swims.
pub fn of(world: &World) -> Option<Arc<RwLock<Navigation>>> {
    world
        .query::<&NavigationHere>()
        .next()
        .map(|(_, here)| here.0.clone())
}

/// A tile as it was built, before the level's areas.
#[derive(Clone)]
pub struct Built {
    pub stamp: u64,
    pub tile: Option<Arc<Tile>>,
}

/// What a navmesh is built for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct For {
    pub name: String,
    pub body: Body,
    pub detail: f32,
    /// A planet and its radius; without one, the level.
    pub planet: Option<(Entity, f64)>,
    pub in_water: InWater,
}

impl For {
    pub fn planet(&self) -> Option<Entity> {
        self.planet.map(|(object, _)| object)
    }

    pub fn grid(&self) -> Grid {
        match self.planet {
            Some((_, radius)) => Grid::around(&self.body, self.detail, radius),
            None => Grid::of(&self.body, self.detail),
        }
    }
}

/// The navmesh of one of the project's bodies, in the level or on a planet of
/// it. The level's come first.
pub struct ForBody {
    pub name: String,
    pub body: Body,
    pub detail: f32,
    pub mesh: Navmesh,
    pub(crate) built: HashMap<TileKey, Built>,
    /// Tiles whose areas have to be cut again.
    dirty: BTreeSet<TileKey>,
    in_water: InWater,
    pub(crate) ground: Ground,
    planet: Option<OnPlanet>,
}

/// What a planet's navmesh has besides: it covers what is near people.
struct OnPlanet {
    object: Entity,
    radius: f64,
    /// The tiles it is to have.
    covers: Arc<HashSet<TileKey>>,
    /// Some of them are still to come.
    arriving: bool,
}

impl ForBody {
    fn new(kind: For, types: &NavTypes) -> Self {
        Self {
            ground: Ground {
                planet: None,
                at: Placement::IDENTITY,
                grid: kind.grid(),
            },
            mesh: Navmesh::new(kind.grid(), types.costs()),
            name: kind.name,
            body: kind.body,
            detail: kind.detail,
            built: HashMap::new(),
            dirty: BTreeSet::new(),
            in_water: kind.in_water,
            planet: kind.planet.map(|(object, radius)| OnPlanet {
                object,
                radius,
                covers: Arc::default(),
                arriving: true,
            }),
        }
    }

    pub(crate) fn kind(&self) -> For {
        For {
            name: self.name.clone(),
            body: self.body,
            detail: self.detail,
            planet: self.planet.as_ref().map(|on| (on.object, on.radius)),
            in_water: self.in_water,
        }
    }

    /// The planet it goes round.
    pub fn planet(&self) -> Option<Entity> {
        self.planet.as_ref().map(|on| on.object)
    }

    /// Both ends are in the world.
    pub fn search(&self, from: DVec3, to: DVec3) -> Result<Search, PathProblem> {
        let ground = &self.ground;
        self.search_in_space(ground.to_space(from), ground.to_space(to))
    }

    pub(crate) fn search_in_space(&self, from: DVec3, to: DVec3) -> Result<Search, PathProblem> {
        Search::new(&self.mesh, from, to, REACH, f64::from(self.body.height))
    }

    /// The place on it nearest to one in the world, at most `reach` metres
    /// away sideways and `rise` up or down.
    pub fn nearest(&self, world: DVec3, reach: f64, rise: f64) -> Option<Place> {
        let ground = &self.ground;
        let on = ground.grid.to_map(ground.to_space(world));
        self.mesh.nearest(on, reach, rise)
    }

    /// Whether those at a place on it swim there.
    pub fn is_swum(&self, on: Place) -> bool {
        self.mesh.ground(on.polygon) == Some(SWUM)
    }

    /// Where a place on it is in the world.
    pub fn place(&self, on: Place) -> DVec3 {
        self.on_map(on.point)
    }

    /// Where in the world a point of its map is ([`npcs_nav::ball`]).
    pub fn on_map(&self, map: DVec3) -> DVec3 {
        self.to_world(self.mesh.grid().to_space(map))
    }

    /// Where in the world is what is in its space, as the points of a way.
    pub fn to_world(&self, space: DVec3) -> DVec3 {
        self.ground.to_world(space)
    }

    /// How far along a ray of the world it first meets walkable ground, in
    /// lengths of `direction`.
    pub fn hit(&self, from: DVec3, direction: DVec3) -> Option<f64> {
        let ground = &self.ground;
        let direction = match ground.planet {
            Some(_) => ground.at.rotation.inverse() * direction,
            None => direction,
        };
        self.mesh.hit(ground.to_space(from), direction)
    }
}

/// A navmesh component's box in the world.
#[derive(Clone, Debug)]
pub struct Covered {
    pub low: DVec3,
    pub high: DVec3,
    pub component: NavmeshComponent,
}

struct Loading {
    from: Mutex<Receiver<(String, BuiltTiles)>>,
    waiting: Vec<(usize, TileKey, Built)>,
}

type BuiltTiles = Vec<(String, Body, f32, Vec<(TileKey, Built)>)>;

pub struct Navigation {
    pub types: NavTypes,
    pub bodies: Vec<ForBody>,
    /// For those who fly or swim.
    pub(crate) open: Vec<Open>,
    pub planets: Planets,
    /// What the ground hides, on the grid of the first body.
    screens: Option<Screens>,
    pub(crate) places: HashMap<Entity, Covered>,
    areas: HashMap<Entity, Cut>,
    /// The file each navmesh component's tiles were read from.
    files: HashMap<Entity, String>,
    loading: HashMap<Entity, Loading>,
    /// Navmesh components with no file, or whose file brought no tile for the
    /// bodies as they are.
    pub(crate) bare: HashSet<Entity>,
    /// In a playing level, the files whose tiles come and go by distance.
    pub(crate) saved: Option<Box<Saved>>,
    /// Set by the game's tick: a playing level follows the ground, and
    /// colliders only while it streams, or for open space.
    pub playing: bool,
    /// The saved tiles of a playing level are taken as they are. Where a level
    /// is edited they may be older than its colliders: a program with an editor
    /// in it compares them with these when it plays, a packaged game does not.
    pub(crate) trusts_saved: bool,
    /// Every tile there is to read has been read and put in place.
    read: bool,
    /// Set by the builder until it has looked at every tile once.
    pub(crate) preparing: bool,
    seen: Option<u64>,
    pub probe: crate::probe::Probe,
    pub(crate) together: Mutex<crate::agent::Together>,
}

/// An area as it was cut.
struct Cut {
    kind: AreaKind,
    /// The planet it is on.
    planet: Option<Entity>,
    /// Those of the object's shape: in the world, or around the planet.
    corners: Vec<DVec3>,
    low: DVec3,
    high: DVec3,
    /// Seen from above, in the level.
    outline: Vec<DVec2>,
}

impl Cut {
    fn is_same(&self, other: &Self) -> bool {
        // On a planet that turns nothing stays the same to the last bit.
        let slack = if self.planet.is_some() { 1e-3 } else { 0.0 };
        let mut corners = self.corners.iter().zip(&other.corners);
        self.kind == other.kind
            && self.planet == other.planet
            && self.corners.len() == other.corners.len()
            && corners.all(|(a, b)| a.abs_diff_eq(*b, slack))
    }

    /// Metres from its middle to its corners.
    fn reach(&self) -> f64 {
        self.high.distance(self.low) * 0.5
    }

    /// The tiles of `body` it may be in.
    fn tiles(&self, body: &ForBody) -> Vec<TileKey> {
        let grid = body.mesh.grid();
        if self.planet != body.planet() {
            return Vec::new();
        }
        if self.planet.is_none() {
            return build::tiles_touching(grid, self.low, self.high).collect();
        }
        let middle = (self.low + self.high) * 0.5;
        grid.near(middle, self.reach() + build::margin(grid))
    }

    /// It as it is cut into the tile at `key`; `None` when it is not there.
    fn on(&self, body: &ForBody, key: TileKey) -> Option<Area> {
        let grid = body.mesh.grid();
        if self.planet != body.planet() {
            return None;
        }
        if self.planet.is_none() {
            let (low, high) = build::reach(grid, key);
            let is_there = self.low.x <= high.x
                && self.high.x >= low.x
                && self.low.z <= high.y
                && self.high.z >= low.y;
            return is_there.then(|| Area {
                outline: self.outline.clone(),
                low: self.low.y,
                high: self.high.y,
                kind: self.kind,
            });
        }
        let middle = (self.low + self.high) * 0.5;
        if !grid.is_near(key, middle, self.reach() + build::margin(grid)) {
            return None;
        }
        // As it lies on the tile's map.
        let half = DVec3::new(0.5, 0.0, 0.5) * grid.tile_size();
        let on = |corner: &DVec3| grid.beside(key.origin(grid) + half, *corner);
        let corners: Vec<DVec3> = self.corners.iter().map(on).collect::<Option<_>>()?;
        let heights = || corners.iter().map(|corner| corner.y);
        let area = Area {
            outline: outline(corners.iter().map(|at| DVec2::new(at.x, at.z)).collect()),
            low: heights().fold(f64::INFINITY, f64::min),
            high: heights().fold(f64::NEG_INFINITY, f64::max),
            kind: self.kind,
        };
        (area.outline.len() >= 3).then_some(area)
    }
}

impl Navigation {
    pub fn new(types: NavTypes) -> Self {
        Self {
            types,
            bodies: Vec::new(),
            open: Vec::new(),
            planets: Planets::default(),
            screens: None,
            places: HashMap::new(),
            areas: HashMap::new(),
            files: HashMap::new(),
            loading: HashMap::new(),
            bare: HashSet::new(),
            saved: None,
            playing: false,
            trusts_saved: !cfg!(feature = "editor"),
            read: false,
            preparing: false,
            seen: None,
            probe: crate::probe::Probe::default(),
            together: Mutex::default(),
        }
    }

    pub fn body(&self, name: &str) -> Option<&ForBody> {
        self.bodies.get(self.body_index(name)?)
    }

    /// The navmesh for `name` of what whoever is at `position` stands on: the
    /// level or a planet.
    pub fn body_at(&self, name: &str, position: DVec3) -> Option<&ForBody> {
        self.bodies.get(self.index_at(name, position)?)
    }

    fn body_index(&self, name: &str) -> Option<usize> {
        self.index_on(name, None)
    }

    pub(crate) fn index_at(&self, name: &str, position: DVec3) -> Option<usize> {
        let planet = self.planets.at(position).map(|planet| planet.object);
        self.index_on(name, planet)
    }

    fn index_on(&self, name: &str, planet: Option<Entity>) -> Option<usize> {
        let name = name.trim();
        self.bodies.iter().position(|body| {
            body.planet() == planet && (name.is_empty() || body.name.eq_ignore_ascii_case(name))
        })
    }

    /// All navmeshes for `name`: the level's, then those of its planets.
    pub fn all_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a ForBody> {
        let name = self.body(name).map(|body| &*body.name);
        let all = self.bodies.iter();
        all.filter(move |body| Some(&*body.name) == name)
    }

    pub(crate) fn mesh(&self, body: usize) -> Option<&Navmesh> {
        Some(&self.bodies.get(body)?.mesh)
    }

    /// The cheapest way for `body` from here to there, in the world.
    pub fn route(&self, body: &str, from: DVec3, to: DVec3) -> Result<Route, PathProblem> {
        let body = self.body_at(body, from).ok_or(PathProblem::StartOffMesh)?;
        let mut route = body.search(from, to)?.finish(&body.mesh)?;
        let ground = &body.ground;
        for at in &mut route.points {
            at.point = ground.to_world(at.point);
        }
        Ok(route)
    }

    /// Changes when the level's navmeshes, areas or links do.
    pub fn level(&self) -> u64 {
        self.seen.unwrap_or_default()
    }

    pub fn places(&self) -> impl Iterator<Item = &Covered> {
        self.places.values()
    }

    /// Whether tiles are still being read or cut.
    pub fn is_settling(&self) -> bool {
        !self.loading.is_empty()
            || self.saved.as_ref().is_some_and(|saved| !saved.started)
            || self.bodies.iter().any(|body| !body.dirty.is_empty())
    }

    /// Whether the level's own tiles are still being read: too early to look
    /// for a way.
    pub fn is_reading(&self) -> bool {
        !self.read
    }

    /// Whether a navmesh has no saved tiles, so that somebody has to build them.
    pub(crate) fn lacks_tiles(&self) -> bool {
        self.read && !self.bare.is_empty()
    }

    /// Whether tiles may still come, so that what is not there yet is not
    /// missing.
    pub fn is_arriving(&self) -> bool {
        !self.read || self.preparing
    }

    /// Whether ground may still come on the way between two places in the
    /// space of `body`, so that one that is not there is not missing.
    pub(crate) fn is_coming(&self, body: usize, from: DVec3, to: DVec3) -> bool {
        if self.is_arriving() || self.is_out(body, from) || self.is_out(body, to) {
            return true;
        }
        let Some(body) = self.bodies.get(body) else {
            return false;
        };
        let Some(on) = &body.planet else { return false };
        let grid = body.mesh.grid();
        let is_covered = |at| on.covers.contains(&TileKey::at(grid, grid.to_map(at)));
        let is_far = grid.around_to(from, to) > FAR_TO_GO;
        on.arriving || !is_covered(from) || !is_far && !is_covered(to)
    }

    /// What the navmesh of a planet covers, and whether all of it is there.
    pub(crate) fn set_covers(
        &mut self,
        body: usize,
        covers: &Arc<HashSet<TileKey>>,
        arriving: bool,
    ) {
        let on = self.bodies.get_mut(body);
        if let Some(on) = on.and_then(|body| body.planet.as_mut()) {
            on.covers = covers.clone();
            on.arriving = arriving;
        }
    }

    /// Take a newly built tile.
    pub(crate) fn set_built(&mut self, body: usize, key: TileKey, built: Built) {
        self.keep(
            body,
            key,
            built.tile.as_ref().map_or(0, |tile| tile.bytes()),
        );
        self.put_tile(body, key, built);
    }

    /// Play changed what is at `key`: a level's saved tile has no say any more.
    fn keep(&mut self, body: usize, key: TileKey, bytes: usize) {
        let is_level = self.bodies[body].planet.is_none();
        if let Some(saved) = self.saved.as_mut().filter(|_| is_level) {
            saved.rebuild(body, key, bytes as u64);
        }
    }

    /// Put a tile in place.
    pub(crate) fn put_tile(&mut self, body: usize, key: TileKey, built: Built) {
        let body = &mut self.bodies[body];
        body.built.insert(key, built);
        mark(body.mesh.grid(), &mut body.dirty, key);
    }

    /// What the ground hides, once some is there.
    pub fn screens(&self) -> Option<&Screens> {
        self.screens.as_ref()
    }

    /// Take the ground of a tile of the first body.
    pub(crate) fn set_screen(&mut self, grid: &Grid, key: TileKey, screen: Option<Arc<Screen>>) {
        let known = self.screens.take().filter(|known| known.grid() == grid);
        let screens = self
            .screens
            .insert(known.unwrap_or_else(|| Screens::new(*grid)));
        screens.set(key, screen);
    }

    pub(crate) fn drop_built(&mut self, body: usize, key: TileKey) {
        if body == 0
            && let Some(screens) = &mut self.screens
        {
            screens.set(key, None);
        }
        self.keep(body, key, 0);
        self.take_tile(body, key);
    }

    /// Take a tile out of memory.
    pub(crate) fn take_tile(&mut self, body: usize, key: TileKey) {
        let body = &mut self.bodies[body];
        if body.built.remove(&key).is_some() {
            mark(body.mesh.grid(), &mut body.dirty, key);
        }
    }

    /// The level's navmesh components, areas and links as they are now.
    fn read(&mut self, world: &World) {
        let places: HashMap<Entity, Covered> =
            attachments::enabled_components::<NavmeshComponent>(world)
                .filter_map(|(instance, owner, component)| {
                    let middle = world_matrix_of(world, owner)?.w_axis.truncate()
                        + DVec3::from_array(component.middle.map(f64::from));
                    let half = DVec3::from_array(
                        component
                            .size
                            .map(|metres| f64::from(metres.max(0.0)) * 0.5),
                    );
                    Some((
                        instance,
                        Covered {
                            low: middle - half,
                            high: middle + half,
                            component: component.clone(),
                        },
                    ))
                })
                .collect();
        self.set_places(places);

        let mut areas = HashMap::new();
        for (instance, owner, component) in
            attachments::enabled_components::<NavAreaComponent>(world)
        {
            let Some(matrix) = world_matrix_of(world, owner) else {
                continue;
            };
            if let Some(cut) = self.area(&component, matrix) {
                let before = self.areas.remove(&instance);
                match before {
                    Some(before) if before.is_same(&cut) => areas.insert(instance, before),
                    before => {
                        for body in &mut self.bodies {
                            before.iter().for_each(|before| recut(body, before));
                            recut(body, &cut);
                        }
                        areas.insert(instance, cut)
                    }
                };
            }
        }
        for gone in std::mem::replace(&mut self.areas, areas).values() {
            self.bodies.iter_mut().for_each(|body| recut(body, gone));
        }

        let crossings: Vec<_> = attachments::enabled_components::<NavLinkComponent>(world)
            .filter_map(|(instance, owner, link)| {
                let matrix = world_matrix_of(world, owner)?;
                let at = |point: [f32; 3]| {
                    matrix.transform_point3(DVec3::from_array(point.map(f64::from)))
                };
                let crossing = Crossing {
                    id: instance.bits(),
                    from: at(link.from),
                    to: at(link.to),
                    both_ways: link.both_ways,
                    cost: link.cost,
                };
                let planet = self.planets.at(crossing.from);
                Some((planet.map(|planet| planet.object), crossing))
            })
            .collect();
        for body in &mut self.bodies {
            let (ground, on) = (&body.ground, body.planet());
            let own = crossings.iter().filter(|(planet, _)| *planet == on);
            let own = own.map(|(_, crossing)| Crossing {
                from: ground.to_space(crossing.from),
                to: ground.to_space(crossing.to),
                ..crossing.clone()
            });
            body.mesh.set_crossings(own.collect());
        }
    }

    /// The bodies the navmesh components ask for, at the finest detail asked.
    fn set_places(&mut self, places: HashMap<Entity, Covered>) {
        for (gone, place) in &std::mem::take(&mut self.places) {
            if !places.contains_key(gone) {
                self.files.remove(gone);
                self.loading.remove(gone);
                self.bare.remove(gone);
                if self.saved.is_some() {
                    // The others may have some of the same tiles: their tables
                    // are read again.
                    self.forget_file(*gone);
                    self.files.clear();
                }
                // A level that left takes its tiles along.
                for index in 0..self.of_level() {
                    let grid = *self.bodies[index].mesh.grid();
                    for key in build::tiles_touching(&grid, place.low, place.high) {
                        if !places.values().any(|other| touches(&grid, other, key)) {
                            self.drop_built(index, key);
                            if let Some(saved) = &mut self.saved {
                                saved.unkeep(index, key);
                            }
                        }
                    }
                }
            }
        }
        let kinds = |of_level: bool, planet: Option<(Entity, f64)>| {
            let places = &places;
            self.types.bodies.iter().filter_map(move |kind| {
                // A planet has no box: what covers it fits what is there.
                let detail = places
                    .values()
                    .filter(|place| of_level || place.component.fits_level)
                    .filter(|place| place.component.is_for(&kind.name))
                    .map(|place| place.component.detail)
                    .fold(0.0, f32::max);
                (detail > 0.0).then(|| For {
                    name: kind.name.clone(),
                    body: kind.body(),
                    detail,
                    planet,
                    in_water: kind.in_water,
                })
            })
        };
        let planets = self.planets.all().iter();
        let on_planets =
            planets.flat_map(|planet| kinds(false, Some((planet.object, planet.radius))));
        let wanted: Vec<For> = kinds(true, None).chain(on_planets).collect();
        let of_level = |all: &[ForBody]| -> Vec<For> {
            let all = all.iter().filter(|body| body.planet.is_none());
            all.map(ForBody::kind).collect()
        };
        let before = of_level(&self.bodies);
        let mut known = std::mem::take(&mut self.bodies);
        for kind in wanted {
            let at = known.iter().position(|body| body.kind() == kind);
            self.bodies.push(match at {
                Some(at) => {
                    let mut body = known.swap_remove(at);
                    body.mesh.set_costs(&self.types.costs());
                    body
                }
                None => ForBody::new(kind, &self.types),
            });
        }
        self.place_planets();
        if before != of_level(&self.bodies) {
            // What is being read is for the bodies as they were.
            self.files.clear();
            self.loading.clear();
            self.stop_streaming();
        }
        self.places = places;
    }

    /// How many of the bodies are the level's own.
    fn of_level(&self) -> usize {
        let on_planet = |body: &ForBody| body.planet.is_some();
        (self.bodies.iter().position(on_planet)).unwrap_or(self.bodies.len())
    }

    /// Take the planets' navmeshes where the planets are.
    fn place_planets(&mut self) {
        for body in &mut self.bodies {
            let Some(on) = body.planet() else { continue };
            let mut planets = (0..).zip(self.planets.all());
            if let Some((number, planet)) = planets.find(|(_, known)| known.object == on) {
                (body.ground.planet, body.ground.at) = (Some(number), planet.at);
            }
        }
    }

    /// The same with their open space.
    pub(crate) fn place_open(&mut self) {
        for open in &mut self.open {
            let Some(on) = open.kind.planet() else {
                continue;
            };
            let mut planets = (0..).zip(self.planets.all());
            if let Some((number, planet)) = planets.find(|(_, known)| known.object == on) {
                (open.ground.planet, open.ground.at) = (Some(number), planet.at);
            }
        }
    }

    fn area(&self, component: &NavAreaComponent, matrix: DMat4) -> Option<Cut> {
        let kind = if component.blocks {
            AreaKind::Blocked
        } else {
            let ground = self.types.ground(&component.ground);
            if ground.is_none() {
                tracing::warn!(
                    "nav area: the project has no ground called `{}`; it is plain ground there",
                    component.ground
                );
            }
            AreaKind::Ground(ground.filter(|&ground| ground != npcs_nav::tile::PLAIN_GROUND)?)
        };
        let half = DVec3::from_array(
            component
                .size
                .map(|metres| f64::from(metres.max(0.0)) * 0.5),
        );
        let corners: Vec<DVec3> = match component.shape {
            NavAreaShape::Box => (0..8)
                .map(|i| half * DVec3::new(sign(i & 1), sign(i & 2), sign(i & 4)))
                .collect(),
            NavAreaShape::Cylinder => (0..24)
                .map(|i| {
                    let (sin, cos) = (f64::from(i / 2) * std::f64::consts::TAU / 12.0).sin_cos();
                    DVec3::new(cos * half.x, half.y * sign(i & 1), sin * half.x)
                })
                .collect(),
        };
        let planet = self.planets.at(matrix.w_axis.truncate());
        let corners: Vec<DVec3> = corners
            .into_iter()
            .map(|corner| matrix.transform_point3(corner))
            .map(|corner| planet.map_or(corner, |planet| planet.at.to_local(corner)))
            .collect();
        let low = corners.iter().copied().reduce(DVec3::min)?;
        let high = corners.iter().copied().reduce(DVec3::max)?;
        let outline = outline(
            corners
                .iter()
                .map(|corner| DVec2::new(corner.x, corner.z))
                .collect(),
        );
        (planet.is_some() || outline.len() >= 3).then_some(Cut {
            kind,
            planet: planet.map(|planet| planet.object),
            corners,
            low,
            high,
            outline,
        })
    }

    /// Start reading the files that are not read, and place what arrived.
    fn read_files(&mut self) {
        let mut to_open = Vec::new();
        for (&instance, place) in &self.places {
            let file = place.component.tiles_asset.trim();
            if file.is_empty() {
                self.bare.insert(instance);
                continue;
            }
            if self.files.get(&instance).is_some_and(|read| read == file) {
                continue;
            }
            self.files.insert(instance, file.to_owned());
            self.read = false;
            self.bare.insert(instance);
            let Some(root) = engine_state::get_project_path() else {
                continue;
            };
            let (path, name) = (Path::new(&root).join(file), file.to_owned());
            to_open.push((instance, path, name));
        }
        for (instance, path, name) in to_open {
            // A game has what is near; the editor has all of it, to write it back.
            if self.playing {
                self.stream_file(instance, path);
                continue;
            }
            let (send, from) = channel();
            editor_task_queue::pools::spawn_background(move || {
                let tiles = read_file(&path).unwrap_or_else(|error| {
                    tracing::warn!("{}: {error}", path.display());
                    Vec::new()
                });
                let _ = send.send((name, tiles));
            });
            self.loading.insert(
                instance,
                Loading {
                    from: Mutex::new(from),
                    waiting: Vec::new(),
                },
            );
        }
        let mut arrived = Vec::new();
        let bodies = &self.bodies;
        let files = &self.files;
        let bare = &mut self.bare;
        self.loading.retain(|instance, loading| {
            match loading.from.get_mut().try_recv() {
                Ok((name, tiles)) if files.get(instance) == Some(&name) => {
                    for (name, body, detail, tiles) in tiles {
                        // Built for a body that has changed since: not its tiles.
                        let of = |b: &ForBody| {
                            b.planet.is_none()
                                && (&b.name, b.body, b.detail) == (&name, body, detail)
                        };
                        if let Some(index) = bodies.iter().position(of) {
                            if !tiles.is_empty() {
                                bare.remove(instance);
                            }
                            loading
                                .waiting
                                .extend(tiles.into_iter().map(|(key, built)| (index, key, built)));
                        }
                    }
                }
                Err(TryRecvError::Empty) => return true,
                _ => {}
            }
            let from = loading.waiting.len().saturating_sub(PLACED_PER_FRAME);
            arrived.extend(loading.waiting.drain(from..));
            !loading.waiting.is_empty()
        });
        for (body, key, built) in arrived {
            // A tile built since the file was opened is newer.
            if self
                .bodies
                .get(body)
                .is_some_and(|body| !body.built.contains_key(&key))
            {
                self.set_built(body, key, built);
            }
        }
    }

    /// Cut areas into the tiles that need it, for as long as a frame allows.
    fn cut(&mut self) {
        profiling::profile_scope!("NPCs::CutTiles");
        let (started, time) = (Instant::now(), Part::Ground.time());
        for body in &mut self.bodies {
            while let Some(key) = body.dirty.pop_first() {
                let built = body.built.get(&key).and_then(|built| built.tile.clone());
                let areas = self.areas.values().filter_map(|cut| cut.on(body, key));
                let areas: Vec<Area> = areas.collect();
                let tile = if areas.is_empty() || built.is_none() {
                    built
                } else {
                    let around = |key| body.built.get(&key)?.tile.as_deref();
                    match build::cut(body.mesh.grid(), key, around, &areas) {
                        Ok(tile) => tile.map(Arc::new),
                        Err(error) => {
                            tracing::warn!("{error}");
                            built
                        }
                    }
                };
                body.mesh.set_tile(key, tile);
                if started.elapsed() >= time {
                    return;
                }
            }
            body.mesh.settle();
        }
        self.read |=
            self.loading.is_empty() && self.saved.as_ref().is_none_or(|saved| saved.started);
    }
}

/// Cut the areas anew into the tiles that `cut` is in.
fn recut(body: &mut ForBody, cut: &Cut) {
    let tiles = cut.tiles(body);
    let built = |key: &TileKey| body.built.contains_key(key);
    body.dirty.extend(tiles.into_iter().filter(built));
}

/// A tile changed: it, and the tiles whose cuts look into it.
fn mark(grid: &Grid, dirty: &mut BTreeSet<TileKey>, key: TileKey) {
    for (x, z) in (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))) {
        let next = TileKey {
            x: key.x + x,
            z: key.z + z,
        };
        // Over the edge of a planet's map.
        let there = match (grid.has(next), x, z) {
            (true, ..) => next,
            (_, _, 0) => grid.across(key, usize::from(x > 0)).0,
            (_, 0, _) => grid.across(key, 2 + usize::from(z > 0)).0,
            _ => continue,
        };
        dirty.insert(there);
    }
}

fn sign(bit: i32) -> f64 {
    if bit == 0 { -1.0 } else { 1.0 }
}

pub(crate) fn touches(grid: &Grid, place: &Covered, key: TileKey) -> bool {
    let (low, high) = build::reach(grid, key);
    place.low.x <= high.x && place.high.x >= low.x && place.low.z <= high.y && place.high.z >= low.y
}

/// The convex outline around `points`.
fn outline(mut points: Vec<DVec2>) -> Vec<DVec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup_by(|a, b| a.distance_squared(*b) < 1e-12);
    let half = |points: &mut dyn Iterator<Item = &DVec2>| {
        let mut side: Vec<DVec2> = Vec::new();
        for &point in points {
            while let [.., a, b] = side[..] {
                if (b - a).perp_dot(point - b) > 1e-12 {
                    break;
                }
                side.pop();
            }
            side.push(point);
        }
        side.pop();
        side
    };
    let mut around = half(&mut points.iter());
    around.extend(half(&mut points.iter().rev()));
    around
}

fn read_file(path: &Path) -> Result<BuiltTiles, String> {
    let bytes = engine_fs::virtual_fs::read_file(path).map_err(|error| error.to_string())?;
    let reader = Reader::open(&bytes).map_err(|error| error.to_string())?;
    let bodies: Vec<_> = reader
        .bodies()
        .map(|(name, body, detail)| (name.to_owned(), body, detail))
        .collect();
    let mut read = Vec::new();
    for (index, (name, body, detail)) in bodies.into_iter().enumerate() {
        let mut tiles = Vec::new();
        for (at, (key, stamp)) in reader.tiles(index).enumerate() {
            let tile = reader
                .tile(index, at)
                .map_err(|error| error.to_string())?
                .map(Arc::new);
            tiles.push((key, Built { stamp, tile }));
        }
        read.push((name, body, detail, tiles));
    }
    Ok(read)
}

/// A file of the project changed: if it is the navigation types, levels that
/// are open have them from the next frame on.
pub fn file_changed(world: &mut World, path: &Path) -> usize {
    if path
        .file_name()
        .is_none_or(|name| name != crate::types::FILE)
    {
        return 0;
    }
    let Some(navigation) = of(world) else {
        return 0;
    };
    let mut navigation = navigation.write();
    navigation.types = NavTypes::load();
    navigation.seen = None;
    1
}

/// Keep `world`'s navigation matching its level. Call it every frame.
pub fn follow(world: &mut World) -> Option<Arc<RwLock<Navigation>>> {
    follow_as(world, false)
}

/// The same, for a level that `playing` says is played.
pub(crate) fn follow_as(world: &mut World, playing: bool) -> Option<Arc<RwLock<Navigation>>> {
    profiling::profile_scope!("NPCs::Navigation");
    let known = of(world);
    let navigation = match known {
        Some(navigation) => navigation,
        None => {
            let home = world.query::<&NavmeshComponent>().next();
            let home = match home.map(|(home, _)| home) {
                Some(home) => home,
                // A level of birds needs no navmesh.
                None if tiles::is_needed(world) => world.spawn(),
                None => return None,
            };
            let navigation = Arc::new(RwLock::new(Navigation::new(NavTypes::load())));
            world.insert(home, NavigationHere(navigation.clone()));
            navigation
        }
    };
    let mut this = navigation.write();
    this.playing |= playing;
    this.planets = Planets::follow(world, &this.planets);
    this.place_planets();
    this.place_open();
    let now = fingerprint(world, &this.planets);
    if this.seen != Some(now) {
        this.seen = Some(now);
        this.read(world);
    }
    this.read_files();
    this.stream(world);
    this.cut();
    drop(this);
    Some(navigation)
}

/// Changes when a navmesh, area or link does, or an object one is on.
fn fingerprint(world: &World, planets: &Planets) -> u64 {
    let mut hash = crate::solids::Hash::default();
    for planet in planets.all() {
        hash.write(&planet.object.bits().to_le_bytes());
        hash.write(&planet.radius.to_le_bytes());
    }
    let mut owners = HashSet::new();
    let mut add = |instance: Entity, value: &[u8]| {
        let Some(owner) = world.get::<ComponentOwner>(instance) else {
            return;
        };
        hash.write(&instance.bits().to_le_bytes());
        hash.write(&[u8::from(owner.is_enabled())]);
        hash.write(value);
        if owners.insert(owner.entity()) {
            let matrix = world_matrix_of(world, owner.entity()).unwrap_or_default();
            let Some(planet) = planets.at(matrix.w_axis.truncate()) else {
                for number in matrix.to_cols_array() {
                    hash.write(&number.to_le_bytes());
                }
                return;
            };
            // What goes along with its planet stays, but for the last digits.
            let turn = planet.at.rotation.inverse();
            for way in [matrix.x_axis, matrix.y_axis, matrix.z_axis] {
                let way = (turn * way.truncate() * 1e3).round().as_ivec3();
                way.to_array()
                    .iter()
                    .for_each(|n| hash.write(&n.to_le_bytes()));
            }
            let at = planet.at.to_local(matrix.w_axis.truncate()) * 1e2;
            let at = at.round().as_i64vec3().to_array();
            at.iter().for_each(|n| hash.write(&n.to_le_bytes()));
        }
    };
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    for (instance, navmesh) in world.query::<&NavmeshComponent>() {
        let [x, y, z] = navmesh.size;
        add(instance, &floats(&[x, y, z, navmesh.detail]));
        add(instance, &floats(&navmesh.middle));
        add(instance, &[u8::from(navmesh.fits_level)]);
        add(instance, navmesh.bodies.as_bytes());
        add(instance, navmesh.tiles_asset.as_bytes());
    }
    for (instance, area) in world.query::<&NavAreaComponent>() {
        let [x, y, z] = area.size;
        add(
            instance,
            &floats(&[
                x,
                y,
                z,
                f32::from(u8::from(area.blocks)),
                f32::from(area.shape as u8),
            ]),
        );
        add(instance, area.ground.as_bytes());
    }
    for (instance, link) in world.query::<&NavLinkComponent>() {
        add(instance, &floats(&[link.from, link.to].concat()));
        add(
            instance,
            &floats(&[link.cost, f32::from(u8::from(link.both_ways))]),
        );
    }
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outline_goes_round_the_outermost_points() {
        let points = [
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 3.0),
            (0.0, 3.0),
            (2.0, 1.0),
            (2.0, 0.0),
            (0.0, 0.0),
        ];
        let around = outline(points.map(DVec2::from).to_vec());
        assert_eq!(around.len(), 4, "{around:?}");
    }

    /// A navigation with one navmesh whose tiles are in `file`, once what
    /// arrives from there is `tiles`.
    fn read(file: &str, tiles: Option<Vec<(TileKey, Built)>>) -> Navigation {
        let (mut world, mut navigation) = (World::new(), Navigation::new(NavTypes::default()));
        let instance = world.spawn();
        let component = NavmeshComponent {
            tiles_asset: file.to_owned().into(),
            ..Default::default()
        };
        let (low, high) = (DVec3::splat(-10.0), DVec3::splat(10.0));
        let place = Covered {
            low,
            high,
            component,
        };
        navigation.set_places(HashMap::from([(instance, place)]));
        navigation.read_files();
        if let Some(tiles) = tiles {
            let first = navigation.bodies[0].kind();
            let (send, from) = channel();
            let all = vec![(first.name, first.body, first.detail, tiles)];
            send.send((file.to_owned(), all)).expect("it is waited for");
            navigation.files.insert(instance, file.to_owned());
            navigation.loading.insert(
                instance,
                Loading {
                    from: Mutex::new(from),
                    waiting: Vec::new(),
                },
            );
            navigation.read_files();
        }
        navigation.cut();
        navigation
    }

    #[test]
    fn a_navmesh_without_saved_tiles_is_known_to_need_building() {
        assert!(read("", None).lacks_tiles(), "it names no file");
        let nothing = read("a.navmesh", Some(Vec::new()));
        assert!(nothing.lacks_tiles(), "its file brought nothing");
        let built = Built {
            stamp: Default::default(),
            tile: None,
        };
        let saved = vec![(TileKey { x: 0, z: 0 }, built)];
        let saved = read("a.navmesh", Some(saved));
        assert!(!saved.is_reading() && !saved.lacks_tiles());
    }
}
