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
use npcs_nav::{Body, Grid, Navmesh, Path as Route, PathProblem, Search, Tile, TileKey};
use parking_lot::{Mutex, RwLock};
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};

use crate::budget::Part;
use crate::components::{NavAreaComponent, NavAreaShape, NavLinkComponent, NavmeshComponent};
use crate::types::NavTypes;

/// Tiles read from a file that one frame puts in place.
const PLACED_PER_FRAME: usize = 256;

/// How far off the navmesh the two ends of a route may be, metres.
pub const REACH: f64 = 2.0;

/// The navigation, on an entity of the level it belongs to.
pub struct NavigationHere(pub Arc<RwLock<Navigation>>);

/// `world`'s navigation; `None` while no level has a navmesh.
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

pub struct ForBody {
    pub name: String,
    pub body: Body,
    pub detail: f32,
    pub mesh: Navmesh,
    pub(crate) built: HashMap<TileKey, Built>,
    /// Tiles whose areas have to be cut again.
    dirty: BTreeSet<TileKey>,
}

impl ForBody {
    pub fn search(&self, from: DVec3, to: DVec3) -> Result<Search, PathProblem> {
        Search::new(&self.mesh, from, to, REACH, f64::from(self.body.height))
    }
}

/// A navmesh component's box in the world.
#[derive(Clone, Debug)]
pub struct Place {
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
    /// What the ground hides, on the grid of the first body.
    screens: Option<Screens>,
    pub(crate) places: HashMap<Entity, Place>,
    areas: HashMap<Entity, Cut>,
    /// The file each navmesh component's tiles were read from.
    files: HashMap<Entity, String>,
    loading: HashMap<Entity, Loading>,
    /// Set by the game's tick: only the ground is followed in a playing level.
    pub playing: bool,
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
    area: Area,
    low: DVec3,
    high: DVec3,
}

impl Navigation {
    pub fn new(types: NavTypes) -> Self {
        Self {
            types,
            bodies: Vec::new(),
            screens: None,
            places: HashMap::new(),
            areas: HashMap::new(),
            files: HashMap::new(),
            loading: HashMap::new(),
            playing: false,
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

    pub(crate) fn body_index(&self, name: &str) -> Option<usize> {
        let name = name.trim();
        self.bodies
            .iter()
            .position(|body| name.is_empty() || body.name.eq_ignore_ascii_case(name))
    }

    pub(crate) fn mesh(&self, body: usize) -> Option<&Navmesh> {
        Some(&self.bodies.get(body)?.mesh)
    }

    /// The cheapest way for `body` from here to there.
    pub fn route(&self, body: &str, from: DVec3, to: DVec3) -> Result<Route, PathProblem> {
        self.search(body, from, to)?
            .finish(&self.body(body).ok_or(PathProblem::StartOffMesh)?.mesh)
    }

    pub fn search(&self, body: &str, from: DVec3, to: DVec3) -> Result<Search, PathProblem> {
        let body = self.body(body).ok_or(PathProblem::StartOffMesh)?;
        body.search(from, to)
    }

    /// Changes when the level's navmeshes, areas or links do.
    pub fn level(&self) -> u64 {
        self.seen.unwrap_or_default()
    }

    pub fn places(&self) -> impl Iterator<Item = &Place> {
        self.places.values()
    }

    /// Whether tiles are still being read or cut.
    pub fn is_settling(&self) -> bool {
        !self.loading.is_empty() || self.bodies.iter().any(|body| !body.dirty.is_empty())
    }

    /// Whether the level's own tiles are still being read: too early to look
    /// for a way.
    pub fn is_reading(&self) -> bool {
        !self.read
    }

    /// Whether tiles may still come, so that what is not there yet is not
    /// missing.
    pub fn is_arriving(&self) -> bool {
        !self.read || self.preparing
    }

    /// Take a newly built tile.
    pub(crate) fn set_built(&mut self, body: usize, key: TileKey, built: Built) {
        let body = &mut self.bodies[body];
        body.built.insert(key, built);
        mark(&mut body.dirty, key);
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
        let body = &mut self.bodies[body];
        if body.built.remove(&key).is_some() {
            mark(&mut body.dirty, key);
        }
    }

    /// The level's navmesh components, areas and links as they are now.
    fn read(&mut self, world: &World) {
        let places: HashMap<Entity, Place> =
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
                        Place {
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
                areas.insert(instance, cut);
            }
        }
        let same = |a: &Cut, b: &Cut| {
            a.area.kind == b.area.kind
                && a.area.outline == b.area.outline
                && a.low == b.low
                && a.high == b.high
        };
        let mut touched = Vec::new();
        for (instance, cut) in &areas {
            match self.areas.get(instance) {
                Some(before) if same(before, cut) => {}
                Some(before) => touched.extend([(before.low, before.high), (cut.low, cut.high)]),
                None => touched.push((cut.low, cut.high)),
            }
        }
        touched.extend(
            self.areas
                .iter()
                .filter(|(gone, _)| !areas.contains_key(gone))
                .map(|(_, cut)| (cut.low, cut.high)),
        );
        self.areas = areas;
        for body in &mut self.bodies {
            for &(low, high) in &touched {
                body.dirty.extend(
                    build::tiles_touching(body.mesh.grid(), low, high)
                        .filter(|key| body.built.contains_key(key)),
                );
            }
        }

        let crossings: Vec<Crossing> = attachments::enabled_components::<NavLinkComponent>(world)
            .filter_map(|(instance, owner, link)| {
                let matrix = world_matrix_of(world, owner)?;
                let at = |point: [f32; 3]| {
                    matrix.transform_point3(DVec3::from_array(point.map(f64::from)))
                };
                Some(Crossing {
                    id: instance.bits(),
                    from: at(link.from),
                    to: at(link.to),
                    both_ways: link.both_ways,
                    cost: link.cost,
                })
            })
            .collect();
        for body in &mut self.bodies {
            body.mesh.set_crossings(crossings.clone());
        }
    }

    /// The bodies the navmesh components ask for, at the finest detail asked.
    fn set_places(&mut self, places: HashMap<Entity, Place>) {
        for (gone, place) in &std::mem::take(&mut self.places) {
            if !places.contains_key(gone) {
                self.files.remove(gone);
                self.loading.remove(gone);
                // A level that left takes its tiles along.
                for index in 0..self.bodies.len() {
                    let grid = *self.bodies[index].mesh.grid();
                    for key in build::tiles_touching(&grid, place.low, place.high) {
                        if !places.values().any(|other| touches(&grid, other, key)) {
                            self.drop_built(index, key);
                        }
                    }
                }
            }
        }
        let before: Vec<String> = self.bodies.iter().map(|body| body.name.clone()).collect();
        let mut fresh = false;
        let mut bodies = Vec::new();
        for kind in &self.types.bodies {
            let detail = places
                .values()
                .filter(|place| place.component.is_for(&kind.name))
                .map(|place| place.component.detail)
                .fold(0.0, f32::max);
            if detail <= 0.0 {
                continue;
            }
            let at = self
                .bodies
                .iter()
                .position(|b| b.name == kind.name && b.body == kind.body() && b.detail == detail);
            bodies.push(match at {
                Some(at) => {
                    let mut body = self.bodies.swap_remove(at);
                    body.mesh.set_costs(&self.types.costs());
                    body
                }
                None => {
                    fresh = true;
                    ForBody {
                        name: kind.name.clone(),
                        body: kind.body(),
                        detail,
                        mesh: Navmesh::new(Grid::of(&kind.body(), detail), self.types.costs()),
                        built: HashMap::new(),
                        dirty: BTreeSet::new(),
                    }
                }
            });
        }
        self.bodies = bodies;
        if fresh || !before.iter().eq(self.bodies.iter().map(|body| &body.name)) {
            // What is being read is for the bodies as they were.
            self.files.clear();
            self.loading.clear();
        }
        self.places = places;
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
        let corners: Vec<DVec3> = corners
            .into_iter()
            .map(|corner| matrix.transform_point3(corner))
            .collect();
        let low = corners.iter().copied().reduce(DVec3::min)?;
        let high = corners.iter().copied().reduce(DVec3::max)?;
        let outline = outline(
            corners
                .iter()
                .map(|corner| DVec2::new(corner.x, corner.z))
                .collect(),
        );
        (outline.len() >= 3).then_some(Cut {
            area: Area {
                outline,
                low: low.y,
                high: high.y,
                kind,
            },
            low,
            high,
        })
    }

    /// Start reading the files that are not read, and place what arrived.
    fn read_files(&mut self) {
        for (&instance, place) in &self.places {
            let file = place.component.tiles_asset.trim();
            if file.is_empty() || self.files.get(&instance).is_some_and(|read| read == file) {
                continue;
            }
            self.files.insert(instance, file.to_owned());
            self.read = false;
            let Some(root) = engine_state::get_project_path() else {
                continue;
            };
            let (path, name) = (Path::new(&root).join(file), file.to_owned());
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
        self.loading.retain(|instance, loading| {
            match loading.from.get_mut().try_recv() {
                Ok((name, tiles)) if files.get(instance) == Some(&name) => {
                    for (name, body, detail, tiles) in tiles {
                        // Built for a body that has changed since: not its tiles.
                        let of =
                            |b: &ForBody| b.name == name && b.body == body && b.detail == detail;
                        if let Some(index) = bodies.iter().position(of) {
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
                let (low, high) = build::reach(body.mesh.grid(), key);
                let areas: Vec<Area> = self
                    .areas
                    .values()
                    .filter(|cut| {
                        cut.low.x <= high.x
                            && cut.high.x >= low.x
                            && cut.low.z <= high.y
                            && cut.high.z >= low.y
                    })
                    .map(|cut| cut.area.clone())
                    .collect();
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
        self.read |= self.loading.is_empty();
    }
}

/// A tile changed: it, and the tiles whose cuts look into it.
fn mark(dirty: &mut BTreeSet<TileKey>, key: TileKey) {
    for (x, z) in (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))) {
        dirty.insert(TileKey {
            x: key.x + x,
            z: key.z + z,
        });
    }
}

fn sign(bit: i32) -> f64 {
    if bit == 0 { -1.0 } else { 1.0 }
}

pub(crate) fn touches(grid: &Grid, place: &Place, key: TileKey) -> bool {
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
    profiling::profile_scope!("NPCs::Navigation");
    let known = of(world);
    if known.is_none() && world.query::<&NavmeshComponent>().next().is_none() {
        return None;
    }
    let navigation = match known {
        Some(navigation) => navigation,
        None => {
            let navigation = Arc::new(RwLock::new(Navigation::new(NavTypes::load())));
            let (home, _) = world.query::<&NavmeshComponent>().next()?;
            world.insert(home, NavigationHere(navigation.clone()));
            navigation
        }
    };
    let mut this = navigation.write();
    let now = fingerprint(world);
    if this.seen != Some(now) {
        this.seen = Some(now);
        this.read(world);
    }
    this.read_files();
    this.cut();
    drop(this);
    Some(navigation)
}

/// Changes when a navmesh, area or link does, or an object one is on.
fn fingerprint(world: &World) -> u64 {
    let mut hash = crate::solids::Hash::default();
    let mut owners = HashSet::new();
    let mut add = |instance: Entity, value: &[u8]| {
        let Some(owner) = world.get::<ComponentOwner>(instance) else {
            return;
        };
        hash.write(&instance.bits().to_le_bytes());
        hash.write(&[u8::from(owner.is_enabled())]);
        hash.write(value);
        if owners.insert(owner.entity()) {
            for number in world_matrix_of(world, owner.entity())
                .unwrap_or_default()
                .to_cols_array()
            {
                hash.write(&number.to_le_bytes());
            }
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
}
