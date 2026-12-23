//! Keeps a level's tiles matching its colliders while it is edited.
//!
//! What changed is read from the world's change journals, so a level nobody
//! edits costs nothing. A change marks the tiles it touches; their stamps (a
//! hash of everything a tile is made from) decide which are built again, on
//! an editor task. A level opened with a current `.navmesh` builds nothing.
//!
//! In a playing level it builds what the saved file lacks, once, and stops.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use editor_task_queue::{TaskDescription, TaskDuration};
use glam::{DMat4, DVec3, Vec3};
use npcs_nav::build::{self, Solid};
use npcs_nav::file::{self, BuiltTile};
use npcs_nav::{Body, Grid, TileKey};
use parking_lot::{Mutex, RwLock};
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::components::{Parent, Transform};
use pulsar_scene_model::hierarchy_transform::MAX_DEPTH;
use pulsar_scenedb::{ChangeCursor, ChangeRead, Entity, Subsystem, World};
use pulsar_world_registry::component_id_for_class;
use rayon::prelude::*;

use crate::components::{NavmeshComponent, NavmeshPath};
use crate::navigation::{self, Built, Navigation, Place, touches};
use crate::solids::{self, COLLIDER, Collider, Hash};

/// A change waits this long for the next one, so a drag is not built at
/// every step of it.
const SETTLE: Duration = Duration::from_millis(120);
/// Colliders whose object shows nothing are looked at again after this, then
/// twice as long each time: a mesh may still be loading.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// Tiles one task builds; the next task takes in what changed meanwhile.
const BATCH: usize = 512;
/// Changes when tiles come out different from the same input.
const REVISION: u8 = 1;

struct Known {
    collider: Collider,
    owner: Entity,
    at: DMat4,
    shown: Option<Arc<Vec<[Vec3; 3]>>>,
    /// `None` while its object shows nothing.
    solid: Option<(Arc<Solid>, u64, DVec3, DVec3)>,
}

impl Known {
    fn make(&mut self) {
        self.solid = solids::solid(
            &self.collider,
            self.at,
            self.shown.as_deref().map(Vec::as_slice),
        )
        .and_then(|solid| {
            let (low, high) = solid.bounds()?;
            let stamp = solids::stamp(&solid);
            Some((Arc::new(solid), stamp, low, high))
        });
    }

    fn bounds(&self) -> Option<(DVec3, DVec3)> {
        self.solid.as_ref().map(|&(_, _, low, high)| (low, high))
    }
}

/// What a tile is built for: stays the same as long as its number means the same.
type For = (String, Body, f32);

struct Running {
    results: Mutex<Receiver<(For, TileKey, Built)>>,
}

/// Whether `world`'s navmeshes, or the path being tried, need more steps:
/// asked every frame, idle ones too.
pub fn needs_steps(world: &World) -> bool {
    navigation::of(world).is_some_and(|navigation| navigation.read().needs_steps())
}

/// The scene subsystem. One per scene.
#[derive(Default)]
pub struct NavmeshBuilder {
    cursors: Vec<ChangeCursor>,
    revision: u64,
    known: HashMap<Entity, Known>,
    /// Colliders to read again, and objects whose triangles may differ.
    changed: HashSet<Entity>,
    reshown: HashSet<Entity>,
    due: Option<Instant>,
    look_again: Option<(Instant, Duration)>,
    places: HashMap<Entity, Place>,
    bodies: Vec<For>,
    dirty: BTreeSet<(usize, TileKey)>,
    running: Option<Running>,
    scanned: bool,
    /// The scene has no navmesh to build.
    asleep: bool,
}

impl NavmeshBuilder {
    pub const NAME: &'static str = "npcs.navmesh_builder";

    /// Tiles waiting to be built.
    pub fn waiting(&self) -> usize {
        self.dirty.len()
    }

    pub fn is_idle(&self) -> bool {
        self.asleep
            || self.scanned && self.due.is_none() && self.dirty.is_empty() && self.running.is_none()
    }

    /// One frame's work.
    pub fn update(&mut self, world: &mut World) {
        let Some(navigation) = navigation::follow(world) else {
            if self.scanned {
                *self = Self::default();
            }
            self.asleep = true;
            return;
        };
        self.asleep = false;
        profiling::profile_scope!("NPCs::NavmeshBuilder");
        self.take_results(&navigation);
        // The file is the best start: building before it is read builds twice.
        if navigation.read().is_settling() && self.dirty.is_empty() && !self.scanned {
            return;
        }
        if navigation.read().playing && self.scanned {
            self.due = None;
        } else {
            self.notice(world);
            let now = Instant::now();
            if self.look_again.is_some_and(|(at, _)| at <= now) {
                self.reshown.extend(
                    self.known
                        .values()
                        .filter(|known| known.solid.is_none())
                        .map(|known| known.owner),
                );
                self.due = Some(now);
            }
            if self.due.is_some_and(|due| due <= now) {
                self.due = None;
                self.scan(world);
                self.scanned = true;
                let solids = self.known.values().filter_map(|known| known.solid.as_ref());
                navigation.write().probe.solids = solids
                    .map(|(solid, _, low, high)| (solid.clone(), *low, *high))
                    .collect();
            }
        }
        self.follow_places(&navigation);
        self.start(&navigation);
        let mut now = navigation.write();
        now.probe.waiting = self.dirty.len();
        now.probe.building = self.running.is_some();
        now.probe.wake = if now.playing {
            None
        } else {
            let again = self.look_again.map(|(at, _)| at);
            self.due.into_iter().chain(again).min()
        };
        now.try_again();
    }

    /// Read what changed since the last frame.
    fn notice(&mut self, world: &World) {
        if self.cursors.is_empty() || world.revision() < self.revision {
            self.restart(world);
        }
        self.revision = world.revision();
        let mut changes = Vec::new();
        let mut lost = false;
        let mut any = false;
        for (index, cursor) in self.cursors.iter_mut().enumerate() {
            changes.clear();
            lost |= world.read_changes(cursor, &mut changes) == ChangeRead::Overflowed;
            for change in &changes {
                match index {
                    // An object moved, or was put under another: the
                    // colliders on it and under it move along, and one above
                    // it shows something else.
                    0 | 1 => {
                        any = true;
                        self.reshown.insert(change.entity);
                    }
                    // A component came, went or was switched.
                    2 => {
                        let class = attachments::meta(world, change.entity)
                            .map(|meta| meta.class_name.as_str());
                        if self.known.contains_key(&change.entity) || class == Some(COLLIDER) {
                            any = true;
                            self.changed.insert(change.entity);
                        }
                    }
                    3 => {
                        any = true;
                        self.changed.insert(change.entity);
                    }
                    // A body started or stopped moving what is on it.
                    _ => {
                        any = true;
                        if let Some(owner) = attachments::owner_of(world, change.entity) {
                            let under = |instance: &Entity| {
                                attachments::owner_of(world, *instance)
                                    .is_some_and(|object| is_under(world, object, owner))
                            };
                            self.changed.extend(colliders(world).filter(under));
                        }
                    }
                }
            }
        }
        if lost {
            self.restart(world);
            any = true;
        }
        if any {
            self.due = Some(Instant::now() + if self.scanned { SETTLE } else { Duration::ZERO });
        }
    }

    /// Read the level from the start.
    fn restart(&mut self, world: &World) {
        self.cursors = vec![
            world.open_change_cursor_coalesced::<Transform>(),
            world.open_change_cursor::<Parent>(),
            world.open_change_cursor::<ComponentOwner>(),
        ];
        for class in [COLLIDER, "RigidBodyComponent"] {
            if let Some(component) = component_id_for_class(class) {
                self.cursors.push(world.open_change_cursor_id(component));
            }
        }
        self.changed = colliders(world).chain(self.known.keys().copied()).collect();
        self.reshown.clear();
        self.due = Some(Instant::now());
    }

    /// Bring what is known of the colliders up to date and mark the tiles
    /// that changed.
    fn scan(&mut self, world: &World) {
        profiling::profile_scope!("NPCs::ReadColliders");
        let mut touched = Vec::new();
        let mut remake: HashSet<Entity> = HashSet::new();
        for instance in std::mem::take(&mut self.changed) {
            let now = world
                .is_alive(instance)
                .then(|| Collider::read(world, instance))
                .flatten();
            let place = attachments::owner_of(world, instance)
                .and_then(|owner| Some((owner, solids::placed(world, owner)?)));
            match (now, place) {
                (Some(collider), Some((owner, at))) => {
                    let known = self.known.entry(instance).or_insert_with(|| Known {
                        collider: collider.clone(),
                        owner,
                        at,
                        shown: None,
                        solid: None,
                    });
                    (known.collider, known.owner, known.at) = (collider, owner, at);
                    known.shown = None;
                    remake.insert(instance);
                }
                _ => touched.extend(
                    self.known
                        .remove(&instance)
                        .and_then(|known| known.bounds()),
                ),
            }
        }
        // What stands on an object that moved moves; what is made from one
        // under it changes shape.
        let moved = std::mem::take(&mut self.reshown);
        if !moved.is_empty() {
            for (&instance, known) in &mut self.known {
                let at = solids::placed(world, known.owner);
                if at.is_some_and(|at| at != known.at) {
                    known.at = at.unwrap_or(known.at);
                    remake.insert(instance);
                }
                if known.collider.shows()
                    && (known.solid.is_none()
                        || moved.iter().any(|&object| {
                            object != known.owner && is_under(world, object, known.owner)
                        }))
                {
                    known.shown = None;
                    remake.insert(instance);
                }
            }
        }
        let wanting: HashMap<Entity, DMat4> = self
            .known
            .values()
            .filter(|known| known.collider.shows() && known.shown.is_none())
            .map(|known| (known.owner, known.at))
            .collect();
        if !wanting.is_empty() {
            // Every owner takes its own part of the level, so all are named.
            let mut owners = wanting;
            owners.extend(
                self.known
                    .values()
                    .filter(|known| known.collider.shows())
                    .map(|known| (known.owner, known.at)),
            );
            let mut shown = solids::shown(world, &owners);
            let shown: HashMap<Entity, Arc<Vec<[Vec3; 3]>>> = shown
                .drain()
                .map(|(owner, triangles)| (owner, Arc::new(triangles)))
                .collect();
            for (&instance, known) in &mut self.known {
                if known.collider.shows() && known.shown.is_none() {
                    known.shown = shown.get(&known.owner).cloned();
                    remake.insert(instance);
                }
            }
        }
        for instance in remake {
            let Some(known) = self.known.get_mut(&instance) else {
                continue;
            };
            let stamp = |known: &Known| known.solid.as_ref().map(|(_, stamp, ..)| *stamp);
            let (before, was) = (stamp(known), known.bounds());
            known.make();
            if stamp(known) != before {
                touched.extend(was);
                touched.extend(known.bounds());
            }
        }
        let missing = self.known.values().any(|known| known.solid.is_none());
        self.look_again = missing.then(|| {
            let wait = self
                .look_again
                .map_or(LOOK_AGAIN, |(_, wait)| (wait * 2).min(LONGEST_WAIT));
            (Instant::now() + wait, wait)
        });
        for (body, (_, kind, detail)) in self.bodies.iter().enumerate() {
            let grid = Grid::of(kind, *detail);
            for &(low, high) in &touched {
                for place in self.places.values() {
                    // Only the part of it that a navmesh is over.
                    let (low, high) = (low.max(place.low), high.min(place.high));
                    if low.x <= high.x && low.z <= high.z {
                        self.dirty
                            .extend(build::tiles_touching(&grid, low, high).map(|key| (body, key)));
                    }
                }
            }
        }
    }

    /// Follow the navmesh components: new boxes need tiles, old ones do not.
    fn follow_places(&mut self, navigation: &RwLock<Navigation>) {
        let now = navigation.read();
        let bodies: Vec<For> = now
            .bodies
            .iter()
            .map(|body| (body.name.clone(), body.body, body.detail))
            .collect();
        let boxes = |places: &HashMap<Entity, Place>| -> HashMap<Entity, (DVec3, DVec3, String)> {
            places
                .iter()
                .map(|(&instance, place)| {
                    (
                        instance,
                        (place.low, place.high, place.component.bodies.clone()),
                    )
                })
                .collect()
        };
        if bodies == self.bodies && boxes(&now.places) == boxes(&self.places) {
            return;
        }
        let same_bodies = bodies == self.bodies;
        self.bodies = bodies;
        let before = std::mem::replace(&mut self.places, now.places.clone());
        drop(now);
        if !same_bodies {
            self.dirty.clear();
        }
        for (index, (_, body, detail)) in self.bodies.iter().enumerate() {
            let grid = Grid::of(body, *detail);
            let changed = |instance: &Entity, place: &Place, other: &HashMap<Entity, Place>| {
                !same_bodies
                    || other.get(instance).is_none_or(|o| {
                        (o.low, o.high, &o.component.bodies)
                            != (place.low, place.high, &place.component.bodies)
                    })
            };
            let old = before
                .iter()
                .filter(|(instance, place)| changed(instance, place, &self.places));
            let new = self
                .places
                .iter()
                .filter(|(instance, place)| changed(instance, place, &before));
            for (_, place) in old.chain(new) {
                self.dirty.extend(
                    build::tiles_touching(&grid, place.low, place.high).map(|key| (index, key)),
                );
            }
        }
    }

    /// Build the next tiles whose input is not what they were built from.
    fn start(&mut self, navigation: &RwLock<Navigation>) {
        if self.running.is_some() || self.dirty.is_empty() || !self.scanned {
            return;
        }
        profiling::profile_scope!("NPCs::ChooseTiles");
        let mut work = Vec::new();
        let mut gone = Vec::new();
        let batch: Vec<(usize, TileKey)> = self.dirty.iter().take(BATCH).copied().collect();
        {
            let now = navigation.read();
            for &(index, key) in &batch {
                self.dirty.remove(&(index, key));
                let Some((name, body, detail)) = self.bodies.get(index) else {
                    continue;
                };
                let grid = Grid::of(body, *detail);
                let within: Vec<(DVec3, DVec3)> = self
                    .places
                    .values()
                    .filter(|place| place.component.is_for(name) && touches(&grid, place, key))
                    .map(|place| (place.low, place.high))
                    .collect();
                if within.is_empty() {
                    gone.push((index, key));
                    continue;
                }
                let (low, high) = build::reach(&grid, key);
                let mut solids: Vec<(u64, Arc<Solid>)> = self
                    .known
                    .values()
                    .filter_map(|known| known.solid.as_ref())
                    .filter(|(_, _, from, to)| {
                        from.x <= high.x && to.x >= low.x && from.z <= high.y && to.z >= low.y
                    })
                    .map(|(solid, stamp, ..)| (*stamp, solid.clone()))
                    .collect();
                solids.sort_by_key(|(stamp, _)| *stamp);
                let stamp = stamp(body, *detail, &within, &solids);
                let built = now.bodies.get(index).and_then(|body| body.built.get(&key));
                if built.is_none_or(|built| built.stamp != stamp) {
                    work.push((index, key, stamp, solids, within));
                }
            }
        }
        if !gone.is_empty() {
            let mut now = navigation.write();
            gone.into_iter()
                .for_each(|(index, key)| now.drop_built(index, key));
        }
        if work.is_empty() {
            return;
        }
        let bodies = self.bodies.clone();
        let (send, results) = channel();
        let count = work.len();
        let title = if count == 1 {
            "Update navmesh (1 tile)".to_owned()
        } else {
            format!("Update navmesh ({count} tiles)")
        };
        editor_task_queue::global().submit(
            TaskDescription::new(title, "navmesh", TaskDuration::Short),
            move |task| {
                let failed = work
                    .into_par_iter()
                    .filter(|(index, key, stamp, solids, within)| {
                        if task.is_cancelled() {
                            return false;
                        }
                        let kind = &bodies[*index];
                        let grid = Grid::of(&kind.1, kind.2);
                        let solids = solids.iter().map(|(_, solid)| &**solid);
                        let tile = build::tile(&kind.1, &grid, *key, solids, &[], within);
                        if let Err(error) = &tile {
                            task.error(error.to_string());
                        }
                        let failed = tile.is_err();
                        let built = Built {
                            stamp: *stamp,
                            tile: tile.ok().flatten().map(Arc::new),
                        };
                        let _ = send.send((kind.clone(), *key, built));
                        failed
                    })
                    .count();
                if failed == 0 {
                    Ok(())
                } else {
                    Err(format!("{failed} tiles could not be built"))
                }
            },
        );
        self.running = Some(Running {
            results: Mutex::new(results),
        });
    }

    fn take_results(&mut self, navigation: &RwLock<Navigation>) {
        let Some(running) = &self.running else { return };
        let mut arrived = Vec::new();
        let done = loop {
            match running.results.lock().try_recv() {
                Ok(result) => arrived.push(result),
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        if !arrived.is_empty() {
            let mut now = navigation.write();
            for ((name, body, detail), key, built) in arrived {
                let index = now
                    .bodies
                    .iter()
                    .position(|b| b.name == name && b.body == body && b.detail == detail);
                if let Some(index) = index {
                    now.set_built(index, key, built);
                }
            }
        }
        if done {
            self.running = None;
        }
    }
}

impl Subsystem for NavmeshBuilder {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn simulate_a(&mut self, world: &mut World, _witness: &pulsar_scenedb::gpu::SimulateA) {
        self.update(world);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Every collider component of the level.
fn colliders(world: &World) -> impl Iterator<Item = Entity> + '_ {
    world
        .query::<&attachments::ComponentMeta>()
        .filter(|(_, meta)| meta.class_name == COLLIDER)
        .map(|(instance, _)| instance)
}

/// Whether `object` is `above` or somewhere under it.
fn is_under(world: &World, object: Entity, above: Entity) -> bool {
    let mut at = object;
    for _ in 0..MAX_DEPTH {
        if at == above {
            return true;
        }
        match world.get::<Parent>(at) {
            Some(parent) => at = parent.0,
            None => return false,
        }
    }
    false
}

fn stamp(body: &Body, detail: f32, within: &[(DVec3, DVec3)], solids: &[(u64, Arc<Solid>)]) -> u64 {
    let mut hash = Hash::default();
    hash.write(&[REVISION]);
    for number in [body.radius, body.height, body.step, body.slope, detail] {
        hash.write(&number.to_le_bytes());
    }
    let mut corners: Vec<[u64; 6]> = within
        .iter()
        .map(|(low, high)| [low.x, low.y, low.z, high.x, high.y, high.z].map(f64::to_bits))
        .collect();
    corners.sort_unstable();
    for number in corners
        .iter()
        .flatten()
        .chain(solids.iter().map(|(stamp, _)| stamp))
    {
        hash.write(&number.to_le_bytes());
    }
    hash.finish()
}

/// Write each navmesh component's tiles to its file, naming the file when it
/// has none. Returns the files written. Call it before the level is saved.
pub fn save(world: &mut World) -> Vec<String> {
    let Some(navigation) = navigation::of(world) else {
        return Vec::new();
    };
    let Some(root) = engine_state::get_project_path() else {
        return Vec::new();
    };
    let places: Vec<(Entity, NavmeshComponent)> =
        attachments::enabled_components::<NavmeshComponent>(world)
            .map(|(instance, _, navmesh)| (instance, navmesh.clone()))
            .collect();
    let mut written = Vec::new();
    for (instance, mut navmesh) in places {
        let Some(bytes) = navigation.read().to_file(instance) else {
            continue;
        };
        if navmesh.tiles_asset.trim().is_empty() {
            let Some(id) = attachments::meta(world, instance).map(|meta| meta.id) else {
                continue;
            };
            navmesh.tiles_asset = NavmeshPath::from(format!("navmeshes/{id}.{}", file::EXTENSION));
            world.insert(instance, navmesh.clone());
        }
        let path = Path::new(&root).join(navmesh.tiles_asset.trim());
        // An unchanged file is not written: it would show as an edit to
        // whoever keeps the project under version control.
        if engine_fs::virtual_fs::read_file(&path).is_ok_and(|before| before == bytes) {
            continue;
        }
        let folder = path
            .parent()
            .map_or(Ok(()), engine_fs::virtual_fs::create_dir_all);
        match folder.and_then(|()| engine_fs::virtual_fs::write_file(&path, &bytes)) {
            Ok(()) => written.push(navmesh.tiles_asset.to_string()),
            Err(error) => {
                tracing::error!("the navmesh {} could not be saved: {error}", path.display())
            }
        }
    }
    written
}

impl Navigation {
    /// The tiles under one navmesh component, as its file holds them. `None`
    /// before any is built.
    fn to_file(&self, instance: Entity) -> Option<Vec<u8>> {
        let place = self.places.get(&instance)?;
        let bodies: Vec<file::Built> = self
            .bodies
            .iter()
            .filter(|body| place.component.is_for(&body.name))
            .map(|body| {
                let mut tiles: Vec<BuiltTile> = body
                    .built
                    .iter()
                    .filter(|(key, _)| touches(body.mesh.grid(), place, **key))
                    .map(|(&key, built)| BuiltTile {
                        key,
                        stamp: built.stamp,
                        tile: built.tile.as_deref().cloned(),
                    })
                    .collect();
                tiles.sort_by_key(|tile| tile.key);
                file::Built {
                    name: body.name.clone(),
                    body: body.body,
                    detail: body.detail,
                    tiles,
                }
            })
            .collect();
        bodies
            .iter()
            .any(|body| !body.tiles.is_empty())
            .then(|| file::write(&bodies))
    }
}
