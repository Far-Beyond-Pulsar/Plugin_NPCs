//! Keeps a level's tiles matching its colliders while it is edited, and the
//! ground under them ([`crate::ground`]) while it is played as well.
//!
//! What changed is read from the world's change journals and the ground's
//! own, so a level nobody edits costs nothing. A change marks the tiles it
//! touches; their stamps (a hash of everything a tile is made from) decide
//! which are built again, off the frame. A level opened with a current
//! `.navmesh` builds nothing.
//!
//! In a playing level the colliders are read once, for what the saved file
//! lacks. After that only the ground is followed: tiles over a hole that was
//! just dug are built before any others, by a job of their own.
//!
//! A level that streams brings colliders as it is played, so there those that
//! come are followed too. Saved tiles have them already and stay; the tiles the
//! game built itself are built again with them. A collider that leaves the world
//! changes no tile, whether its cell took it or play destroyed it; one that is
//! switched off does. A tile that is built while a collider over it is out lacks
//! it until it is back.
//!
//! Open space ([`crate::open`]) is saved nowhere, so while someone flies or swims
//! it follows every collider that comes or goes, or that a script moves
//! ([`moving`]), in any level.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use engine_backend::scene::content::is_arriving;
use glam::{DMat4, DVec3, Vec3};
use npcs_nav::build::{self, BuildError, Solid, Under};
use npcs_nav::file::{self, BuiltTile};
use npcs_nav::sight::Screen;
use npcs_nav::water::Water;
use npcs_nav::{Columns, Grid, TileKey};
use parking_lot::{Mutex, RwLock};
use physics_api::collider::Placed;
use pulsar_class::replication::has_authority;
use pulsar_liquids::Liquids;
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::components::{Parent, Transform};
use pulsar_scene_model::frames::RigidFrame;
use pulsar_scene_model::hierarchy_transform::{MAX_DEPTH, world_matrix_of};
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChangeKind, Entity, Subsystem, World};
use pulsar_solids::absent::Area;
use pulsar_solids::{Placement, Region};
use pulsar_world_registry::component_id_for_class;
use rayon::prelude::*;

use crate::agent::{self, NavAgentComponent};
use crate::components::{NavmeshComponent, NavmeshPath};
use crate::ground::{Ground, Reader};
use crate::navigation::{self, Built, Covered, For, ForBody, Navigation, NavigationHere, touches};
use crate::open::tiles::{self, Stands, Tiles};
use crate::planets::Planets;
use crate::solids::{self, COLLIDER, Hash};
use crate::types::InWater;
use crate::unread::Unread;
use crate::waters::{self, Near, Waters};
use moving::Moving;

mod moving;

/// A change waits this long for the next one, so a drag is not built at
/// every step of it.
const SETTLE: Duration = Duration::from_millis(120);
/// Colliders whose object does not show everything yet are looked at again
/// after this, then twice as long each time: a mesh may still be loading.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How long a game waits for them before it checks its saved tiles: one that
/// lacks a collider would be built again without it.
const WAIT_FOR_MESHES: Duration = Duration::from_secs(10);
/// Colliders that a playing game reads in one tick, and those of them whose
/// triangles it takes from what their objects show, so that a cell that arrives
/// is no hitch. Guesses; the second is what physics takes.
const READ_AT_ONCE: usize = 16;
const SHOW_AT_ONCE: usize = 4;
/// While more comes than it reads at once, open space hears of what it has read
/// this often: each time takes a look at every collider there is. A guess.
const LONGEST_UNTOLD: Duration = Duration::from_secs(1);
/// Tiles one task builds; the next task takes in what changed meanwhile, and
/// on planets which are nearest now.
const BATCH: usize = 512;
const FEW: usize = 128;
/// A navmesh that fits the level reaches this far from what has a collider,
/// and in steps this large, metres: it is seldom that it has to grow.
const ROOM: DVec3 = DVec3::new(1.0, 3.0, 1.0);
const FIT_STEP: DVec3 = DVec3::new(32.0, 8.0, 32.0);
/// The box is kept as f32, from its object. This is more than what that rounds
/// off, and far less than a step, metres.
const ROUNDING: DVec3 = DVec3::splat(0.01);
/// How far around an NPC it covers terrain, and the most it reaches from its
/// object: what lies further is for one of its own.
const AROUND_NPC: DVec3 = DVec3::new(96.0, 96.0, 96.0);
const FARTHEST: DVec3 = DVec3::new(1024.0, 4096.0, 1024.0);
/// On a planet a navmesh covers what is so near to an NPC, and to the straight
/// way to where it goes; to the first part of that when it is further
/// than `FAR_TO_GO`.
const AROUND_WALKER: f64 = 64.0;
const AROUND_WAY: f64 = 32.0;
pub(crate) const FAR_TO_GO: f64 = 1024.0;
const FIRST_PART: f64 = 768.0;
/// What is so much further off than that is let go again, metres.
const LET_GO: f64 = 64.0;
/// NPCs are looked at by the cube they are in, metres: one that walks changes
/// what is covered only now and then.
const CUBE: f64 = 32.0;
/// Metres below which, and above which, there is no ground.
const BOTTOMLESS: f64 = 1.0e9;
/// How often it is looked at where the NPCs on terrain are.
const FIT_AGAIN: Duration = Duration::from_millis(500);
/// Changes when tiles come out different from the same input.
const REVISION: u8 = 1;

/// The files read in one pass, so that many colliders of one are read once.
#[derive(Default)]
struct Files(HashMap<(String, [u32; 3]), Option<Arc<Vec<[Vec3; 3]>>>>);

impl Files {
    fn triangles(&mut self, path: &str, scale: Vec3) -> Option<Arc<Vec<[Vec3; 3]>>> {
        let key = (path.to_owned(), scale.to_array().map(f32::to_bits));
        self.0
            .entry(key)
            .or_insert_with(|| solids::file_triangles(path, scale).map(Arc::new))
            .clone()
    }
}

struct Known {
    /// As large as `scale`, its object's, makes it.
    collider: Placed,
    scale: Vec3,
    owner: Entity,
    /// In the world, and in the frame of the planet it is on, if any.
    placed: DMat4,
    /// The rigid frame it is under, but for the planet it is on, and where that
    /// was when it was read.
    frame: Option<(Entity, Place)>,
    planet: Option<Entity>,
    at: DMat4,
    shown: Option<Arc<Vec<[Vec3; 3]>>>,
    /// The file it names, for one made from a file; `shown` is then what the
    /// file holds, at `scale`.
    file: Option<String>,
    /// It is made of what its object shows, and part of that is still loading,
    /// or was not asked for yet.
    arrives: bool,
    /// `None` until its object has shown something.
    solid: Option<(Arc<Solid>, u64, DVec3, DVec3)>,
    /// A script moves it: open space has it and the navmesh does not.
    is_carried: bool,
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

    /// Whether it may show more than it did when it was asked: some of it loads,
    /// or it showed nothing, and may be given something.
    fn may_show_more(&self) -> bool {
        self.arrives || solids::shows(&self.collider) && self.shown.is_none()
    }

    fn bounds(&self) -> Option<Touched> {
        let (_, _, low, high) = self.solid.as_ref()?;
        Some((self.planet, *low, *high))
    }

    /// Whether it stands elsewhere on its ground now that it is at `placed`.
    fn is_moved(&mut self, planets: &Planets, placed: DMat4) -> bool {
        self.placed = placed;
        let now = on_ground(planets, placed);
        if is_same_place(&now, &(self.planet, self.at)) {
            return false;
        }
        (self.planet, self.at) = now;
        true
    }

    /// Note where its frame is, if it is in one that is not its planet.
    fn stands_in_frame(&mut self, world: &World, planets: &Planets) {
        let frame = frame_of(world, self.owner).filter(|it| Some(*it) != self.planet);
        self.frame = frame.and_then(|frame| {
            let placed = solids::placed(world, frame)?;
            Some((frame, on_ground(planets, placed)))
        });
    }

    /// Whether the frame it was read under stands elsewhere on its ground by now,
    /// or is gone.
    fn is_left_behind(&self, world: &World, planets: &Planets) -> bool {
        self.frame.as_ref().is_some_and(|(frame, was)| {
            let now = solids::placed(world, *frame).map(|placed| on_ground(planets, placed));
            now.is_none_or(|now| !is_same_place(&now, was))
        })
    }
}

/// The planet that something is on, if any, and where on it or in the world.
type Place = (Option<Entity>, DMat4);

fn is_same_place(a: &Place, b: &Place) -> bool {
    a.0 == b.0
        && match a.0 {
            None => a.1 == b.1,
            // On a planet that turns nothing stays the same to the last bit.
            Some(_) => {
                let turned = |axis: usize| a.1.col(axis).distance(b.1.col(axis));
                (0..3).all(|axis| turned(axis) < 1e-5) && turned(3) < 1e-3
            }
        }
}

/// A box in the world, or in the frame of a planet.
type Touched = (Option<Entity>, DVec3, DVec3);

/// The planet that something at `placed` is on, and where on it.
fn on_ground(planets: &Planets, placed: DMat4) -> Place {
    let Some(planet) = planets.at(placed.w_axis.truncate()) else {
        return (None, placed);
    };
    let turn = planet.at.rotation.inverse();
    let at = planet.at.to_local(placed.w_axis.truncate());
    let (_, rotation, _) = placed.to_scale_rotation_translation();
    let at = DMat4::from_rotation_translation(turn * rotation, at);
    (Some(planet.object), at)
}

/// Tiles being built off the frame.
struct Running {
    /// Later jobs have higher numbers: what they say of a tile holds.
    number: u64,
    results: Mutex<Receiver<Done>>,
}

/// What came of a tile, with the place of its body in [`NavmeshBuilder::bodies`].
struct Done {
    body: usize,
    kind: For,
    key: TileKey,
    made: Made,
    /// What its ground hides: read for the first body.
    screen: Option<Arc<Screen>>,
}

enum Made {
    /// It stays as it is.
    Same,
    /// Its ground is still loading; it is asked for again when that is known.
    Loading,
    New(Built),
}

/// A tile to look at.
struct Work {
    body: usize,
    key: TileKey,
    /// Of everything but the ground.
    stamp: u64,
    /// The stamp of the tile there now.
    before: Option<u64>,
    solids: Vec<Arc<Solid>>,
    within: Vec<(DVec3, DVec3)>,
    /// Where its planet was when the liquids were looked at, which are told in
    /// the world.
    at: Option<Placement>,
}

/// Whether `world`'s navmeshes, or the path being tried, need more steps:
/// asked every frame, idle ones too.
pub fn needs_steps(world: &World) -> bool {
    navigation::of(world).is_some_and(|navigation| navigation.read().needs_steps())
}

/// What a cursor of the builder reads.
#[derive(Clone, Copy)]
enum Follows {
    /// Where objects are, or what they are under.
    Places,
    /// Which components there are, and which are switched on.
    Attached,
    Colliders,
    /// Which bodies physics moves.
    Bodies,
}

/// The scene subsystem. One per scene.
#[derive(Default)]
pub struct NavmeshBuilder {
    cursors: Vec<(Follows, ChangeCursor)>,
    revision: u64,
    known: HashMap<Entity, Known>,
    /// Colliders that are no ground: the mesh file they name cannot be read.
    unread: Unread,
    /// Colliders to read again, and objects whose triangles may differ.
    changed: HashSet<Entity>,
    reshown: HashSet<Entity>,
    /// Colliders that take what their objects show in the next scan.
    to_show: HashSet<Entity>,
    due: Option<Instant>,
    look_again: Option<(Instant, Duration)>,
    /// When navmeshes that fit the level are fitted again.
    fit_due: Option<Instant>,
    /// The boxes they were given last, in the world, before they were cut to
    /// `FARTHEST` and to steps.
    fitted: HashMap<Entity, (DVec3, DVec3)>,
    places: HashMap<Entity, Covered>,
    bodies: Vec<For>,
    dirty: BTreeSet<(usize, TileKey)>,
    running: Option<Running>,
    ground: Ground,
    /// Tiles whose ground was changed, and when they are built.
    dug: BTreeSet<(usize, TileKey)>,
    dug_due: Option<Instant>,
    digging: Option<Running>,
    jobs: u64,
    /// The last job each tile being built is in.
    newest: HashMap<(usize, TileKey), u64>,
    planets: Planets,
    waters: Waters,
    /// The open space of those who fly or swim, and the colliders that came or
    /// went since it was told.
    open: Tiles,
    touched: Vec<Touched>,
    moving: Moving,
    /// Someone flies or swims, or did: what a script moves is read as well.
    reads_carried: bool,
    /// Since when colliders are read that it was not told of.
    untold: Option<Instant>,
    /// Components that come and go in a playing level that does not stream.
    arrivals: Option<ChangeCursor>,
    /// The colliders that came or were switched since it began, which only open
    /// space follows. None while the level streams.
    arrived: HashSet<Entity>,
    /// What each body's navmesh covers of its planet, and as of when.
    covers: Vec<Cover>,
    covered: Option<(Instant, u64)>,
    /// When it is looked at again who is where on the planets.
    cover_due: Option<Instant>,
    scanned: bool,
    /// Where the world lacks part of the level, and the tiles there that are
    /// left as they are until it has it.
    absent: Arc<[Area]>,
    left: BTreeSet<(usize, TileKey)>,
    /// Saved tiles that are not looked at while a game still reads colliders:
    /// they have what is on its way.
    later: BTreeSet<(usize, TileKey)>,
    /// Saved tiles that are not loaded: they are looked at when they are.
    unlooked: BTreeSet<(usize, TileKey)>,
    /// Tiles of the level that this game built, which no file has as they are.
    own: HashSet<(usize, TileKey)>,
    /// Until when a game waits for meshes that are still loading.
    hold: Option<Instant>,
    /// Tiles whose ground is still loading.
    unknown: HashSet<(usize, TileKey)>,
    built: u64,
    /// Every tile has been looked at once.
    ready: bool,
    /// The scene has no navmesh to build.
    asleep: bool,
}

/// What a navmesh covers of a planet.
#[derive(Default)]
struct Cover {
    /// Where the people are, and their ways.
    cubes: Cubes,
    tiles: Arc<HashSet<TileKey>>,
    /// How far each tile is from someone, or along their way, metres.
    order: HashMap<TileKey, u32>,
}

/// Each with how far along someone's way it is, metres.
type Cubes = HashMap<Cube, u32>;

/// A cube of a planet's space with someone in it, or someone's way through it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Cube {
    at: [i64; 3],
    is_way: bool,
}

impl Cube {
    fn new(space: DVec3, is_way: bool) -> Self {
        let at = (space / CUBE).round().as_i64vec3().to_array();
        Self { at, is_way }
    }

    fn middle(&self) -> DVec3 {
        DVec3::from_array(self.at.map(|n| n as f64 * CUBE))
    }

    fn tiles(&self, grid: &Grid, further: f64) -> Vec<TileKey> {
        let reach = if self.is_way {
            AROUND_WAY
        } else {
            AROUND_WALKER
        };
        let to_corner = CUBE * 0.75_f64.sqrt();
        grid.near(self.middle(), reach + to_corner + further)
    }
}

impl NavmeshBuilder {
    pub const NAME: &'static str = "npcs.navmesh_builder";

    /// Tiles waiting to be built.
    pub fn waiting(&self) -> usize {
        self.dirty.len() + self.dug.len()
    }

    /// Tiles built so far: those that were up to date already are not.
    pub fn built(&self) -> u64 {
        self.built
    }

    pub fn is_idle(&self) -> bool {
        self.asleep || self.cover_due.is_none() && self.is_quiet()
    }

    fn is_quiet(&self) -> bool {
        self.asleep
            || self.scanned
                && self.due.is_none()
                && self.fit_due.is_none()
                && self.waiting() == 0
                && self.running.is_none()
                && self.digging.is_none()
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
        let before = world.revision();
        let moved = before != self.revision && self.ground.has(None);
        self.work(world, &navigation);
        if moved && self.fit_due.is_none() {
            self.fit_due = Some(Instant::now() + FIT_AGAIN);
        }
        if self.scanned && self.fit_due.is_some_and(|due| due <= Instant::now()) {
            self.fit_due = None;
            self.fit(world);
        }
        let mut now = navigation.write();
        let due = self.fit_due.into_iter().chain(self.cover_due);
        now.probe.wake = now.probe.wake.into_iter().chain(due).min();
    }

    /// Make the navmeshes that fit the level as large as it is.
    fn fit(&mut self, world: &mut World) {
        let fitted: Vec<(Entity, DVec3, NavmeshComponent)> =
            attachments::enabled_components::<NavmeshComponent>(world)
                .filter(|(_, _, navmesh)| navmesh.fits_level)
                .filter_map(|(instance, owner, navmesh)| {
                    let at = world_matrix_of(world, owner)?.w_axis.truncate();
                    Some((instance, at, navmesh.clone()))
                })
                .collect();
        let before = std::mem::take(&mut self.fitted);
        if fitted.is_empty() {
            return;
        }
        let mut boxes: Vec<(DVec3, DVec3)> = (self.known.values())
            .filter_map(Known::bounds)
            .filter(|(planet, ..)| planet.is_none())
            .map(|(_, low, high)| (low - ROOM, high + ROOM))
            .collect();
        if self.ground.has(None) {
            let npcs = attachments::enabled_components::<NavAgentComponent>(world);
            let places = npcs.filter_map(|(_, npc, _)| world_matrix_of(world, npc));
            let around = places.map(|matrix| matrix.w_axis.truncate());
            let around = around.filter(|&at| self.planets.number_at(at).is_none());
            boxes.extend(around.map(|at| (at - AROUND_NPC, at + AROUND_NPC)));
        }
        let is_loading = self
            .known
            .values()
            .any(|known| known.arrives && known.solid.is_none());
        let join = |a: (DVec3, DVec3), b: (DVec3, DVec3)| (a.0.min(b.0), a.1.max(b.1));
        for (instance, at, navmesh) in fitted {
            // The rest of the level may be why it is as large as it is. That
            // part stays where it is while the object is dragged.
            // What is still loading may be why, too.
            let now = (!self.absent.is_empty() || is_loading).then(|| {
                let known = before.get(&instance).copied();
                known.unwrap_or_else(|| saved_box(at, &navmesh))
            });
            if let Some(whole) = boxes.iter().chain(&now).copied().reduce(join) {
                // Before it is cut: the object may be dragged back.
                self.fitted.insert(instance, whole);
            }
            let near = boxes.iter().chain(&now).filter_map(|&(low, high)| {
                let (low, high) = (low.max(at - FARTHEST), high.min(at + FARTHEST));
                low.cmple(high).all().then_some((low, high))
            });
            let Some((low, high)) = near.reduce(join) else {
                continue;
            };
            let low = (low / FIT_STEP).floor() * FIT_STEP;
            let high = (high / FIT_STEP).ceil() * FIT_STEP;
            let fits = NavmeshComponent {
                size: (high - low).as_vec3().to_array(),
                middle: ((low + high) * 0.5 - at).as_vec3().to_array(),
                ..navmesh.clone()
            };
            if (fits.size, fits.middle) != (navmesh.size, navmesh.middle) {
                world.insert(instance, fits);
            }
        }
    }

    fn work(&mut self, world: &World, navigation: &RwLock<Navigation>) {
        profiling::profile_scope!("NPCs::NavmeshBuilder");
        let (playing, trusts_saved, lacks_tiles) = {
            let now = navigation.read();
            self.planets = now.planets.clone();
            (now.playing, now.trusts_saved, now.lacks_tiles())
        };
        let absent = pulsar_solids::absent::areas(world);
        if !Arc::ptr_eq(&absent, &self.absent) {
            self.absent = absent;
            self.dirty.append(&mut self.left);
            if self.scanned {
                // Once all of the level is here a box that was too large fits
                // again, whether or not a collider came.
                self.due.get_or_insert(Instant::now() + SETTLE);
            }
        }
        let mut changed = Vec::new();
        self.ground.follow(world, &self.planets, &mut changed);
        let mut flooded = Vec::new();
        let minds = |body: &For| body.in_water != InWater::Walks;
        if self.bodies.is_empty() || self.bodies.iter().any(minds) {
            self.waters
                .follow(world, &self.planets, playing, &mut flooded);
        }
        // The saved tiles are all there is to a packaged level without ground
        // or water that changes, or that comes as people walk on it. A level that was
        // never saved with its tiles has them built here.
        let is_open = playing && tiles::is_needed(world);
        if is_open && !self.reads_carried && self.scanned {
            // Those that a script moves were left out until now.
            let left_out = colliders(world).filter(|one| !self.known.contains_key(one));
            let left_out: Vec<Entity> = left_out.collect();
            self.arrived.extend(&left_out);
            self.changed.extend(left_out);
            self.due.get_or_insert(Instant::now());
        }
        self.reads_carried = playing && (is_open || self.reads_carried);
        let arrived = navigation.write().take_arrived();
        for tile in arrived {
            if self.unlooked.remove(&tile) {
                self.dirty.insert(tile);
            }
        }
        self.asleep = playing
            && !is_open
            && trusts_saved
            && !self.ground.has(None)
            && self.planets.all().is_empty()
            && !lacks_tiles
            && !self.waters.moves
            && !self.scanned;
        if self.asleep {
            return;
        }
        self.take_results(navigation);
        // The file is the best start: building before it is read builds twice.
        if navigation.read().is_settling() && self.dirty.is_empty() && !self.scanned {
            return;
        }
        let more_may_come = !self.absent.is_empty();
        // Until the scan that ends it, what the last of the level did counts.
        let follows_all = more_may_come || !self.cursors.is_empty();
        if !(playing && self.scanned) || follows_all {
            self.arrived.clear();
            self.notice(world, playing);
        } else if is_open {
            self.notice_arrivals(world);
        }
        let now = Instant::now();
        if self.look_again.is_some_and(|(at, _)| at <= now) {
            let waiting = self.known.iter().filter(|(_, known)| known.may_show_more());
            self.to_show.extend(waiting.map(|(&instance, _)| instance));
            self.due = Some(now);
        }
        let mut is_told = false;
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            self.scan(world, playing);
            self.fit_due = Some(now);
            if playing {
                if !more_may_come && !self.cursors.is_empty() {
                    // From here on only open space follows colliders.
                    self.cursors.clear();
                    self.arrivals = Some(world.open_change_cursor::<ComponentOwner>());
                }
                self.hold.get_or_insert(now + WAIT_FOR_MESHES);
            }
            self.scanned = true;
            let untold = *self.untold.get_or_insert(now);
            is_told = self.due.is_none() || now >= untold + LONGEST_UNTOLD;
        }
        let mut touched = Vec::new();
        if is_told {
            self.untold = None;
            navigation.write().probe.solids = self.stands(|_| true).collect();
            touched = std::mem::take(&mut self.touched);
        }
        if is_open {
            // With `touched`: a tile that is built before `stands` has the
            // change would stay without it.
            let known = &self.known;
            let others = (self.moving).follow(world, &self.planets, known, is_told, &mut touched);
            if others.still {
                let still = self.stands(|instance| self.moving.is_still(instance));
                self.open.stands = Arc::new(Stands::new(still));
            }
            if others.moving {
                self.open.moving = Arc::new(Stands::new(self.moving.stands()));
            }
            let touched = touched.into_iter();
            let touched = touched.map(|(planet, min, max)| (planet, Region { min, max }));
            let changed = changed.iter().copied().chain(touched);
            let can_build = self.scanned;
            self.open
                .follow(world, navigation, &self.ground, changed, can_build);
        } else {
            self.moving = Moving::default();
        }
        self.follow_places(navigation);
        self.cover(world, navigation);
        changed.append(&mut flooded);
        if playing && self.waters.is_due() {
            self.mark_flowing(world, &navigation.read());
        }
        self.mark_ground(&changed, if playing { Duration::ZERO } else { SETTLE });
        if self.scanned {
            self.start(navigation, playing);
        }
        if playing {
            // A game keeps the box the level was saved with.
            self.fit_due = None;
        }
        let arriving = self.arriving();
        let mut now = navigation.write();
        for (body, (cover, is_arriving)) in self.covers.iter().zip(arriving).enumerate() {
            now.set_covers(body, &cover.tiles, is_arriving || !self.scanned);
        }
        self.ready |= self.is_quiet() && self.unknown.is_empty() && !now.is_settling();
        now.preparing = !self.ready;
        now.probe.waiting = self.waiting();
        now.probe.building = self.running.is_some() || self.digging.is_some();
        now.probe.wake = if now.playing {
            None
        } else {
            let again = self.look_again.map(|(at, _)| at);
            [self.due, self.dug_due, again].into_iter().flatten().min()
        };
        now.try_again();
    }

    /// Whether each body still waits for ground on its planet.
    fn arriving(&self) -> Vec<bool> {
        let mut arriving = vec![false; self.bodies.len()];
        if self.planets.all().is_empty() {
            return arriving;
        }
        let first = TileKey {
            x: i32::MIN,
            z: i32::MIN,
        };
        for (body, is_arriving) in arriving.iter_mut().enumerate() {
            let own = (body, first)..(body + 1, first);
            *is_arriving = [&self.dirty, &self.dug]
                .iter()
                .any(|all| all.range(own.clone()).next().is_some());
        }
        for &(body, _) in self.newest.keys().chain(&self.unknown) {
            arriving[body] = true;
        }
        arriving
    }

    /// Have ground under and around everyone who is on a planet, and on their
    /// ways.
    fn cover(&mut self, world: &World, navigation: &RwLock<Navigation>) {
        self.cover_due = None;
        if self.bodies.iter().all(|body| body.planet.is_none()) {
            return;
        }
        let (now, revision) = (Instant::now(), world.revision());
        if let Some((when, seen)) = self.covered {
            if seen == revision {
                return;
            }
            if now < when + FIT_AGAIN {
                self.cover_due = Some(when + FIT_AGAIN);
                return;
            }
        }
        profiling::profile_scope!("NPCs::CoverPlanets");
        self.covered = Some((now, revision));
        let cubes = self.where_people_are(world, &navigation.read());
        for (body, (cubes, cover)) in cubes.into_iter().zip(&mut self.covers).enumerate() {
            let is_same = cubes.len() == cover.cubes.len();
            if is_same && cubes.keys().all(|cube| cover.cubes.contains_key(cube)) {
                continue;
            }
            let grid = self.bodies[body].grid();
            let mut order = HashMap::new();
            for (cube, &along) in &cubes {
                for key in cube.tiles(&grid, 0.0) {
                    let far = along + grid.away(key, cube.middle()) as u32;
                    let known = order.entry(key).or_insert(far);
                    *known = far.min(*known);
                }
            }
            let mut tiles: HashSet<TileKey> = order.keys().copied().collect();
            let stay = cubes.keys().flat_map(|cube| cube.tiles(&grid, LET_GO));
            let stay: HashSet<TileKey> = stay.collect();
            tiles.extend(cover.tiles.iter().filter(|key| stay.contains(key)));
            let other = tiles.symmetric_difference(&cover.tiles);
            self.dirty.extend(other.map(|&key| (body, key)));
            *cover = Cover {
                cubes,
                tiles: Arc::new(tiles),
                order,
            };
        }
    }

    /// The cubes of each body's planet that its people are in, and that their
    /// ways lead through.
    fn where_people_are(&self, world: &World, navigation: &Navigation) -> Vec<Cubes> {
        let mut cubes = vec![Cubes::new(); self.bodies.len()];
        let npcs = attachments::enabled_components::<NavAgentComponent>(world);
        for (instance, npc, agent) in npcs {
            let at = world_matrix_of(world, npc).map(|matrix| matrix.w_axis.truncate());
            let on = at.and_then(|at| navigation.index_at(&agent.body, at));
            let (Some(at), Some(body)) = (at, on) else {
                continue;
            };
            let ground = &navigation.bodies[body].ground;
            if ground.planet.is_none() {
                continue;
            }
            let (here, cubes) = (ground.to_space(at), &mut cubes[body]);
            cubes.insert(Cube::new(here, false), 0);
            let Some(goal) = agent::goal_on(world, instance, ground) else {
                continue;
            };
            let radius = here.length();
            let (from, to) = (here.normalize_or_zero(), goal.normalize_or_zero());
            let far = from.angle_between(to) * radius;
            let part = if far > FAR_TO_GO {
                FIRST_PART / far
            } else {
                1.0
            };
            let steps = (far * part / CUBE).ceil();
            let on_way = |step: u32| from.slerp(to, f64::from(step) / steps * part) * radius;
            for step in 1..=steps as u32 {
                let along = step * CUBE as u32;
                let known = cubes.entry(Cube::new(on_way(step), true));
                let known = known.or_insert(along);
                *known = along.min(*known);
            }
        }
        cubes
    }

    /// The tiles of a body that touch a box and are to be there.
    fn tiles(&self, body: usize, (planet, low, high): Touched) -> Vec<(usize, TileKey)> {
        let kind = &self.bodies[body];
        if kind.planet() != planet {
            return Vec::new();
        }
        let grid = kind.grid();
        let tiles: Vec<TileKey> = if planet.is_none() {
            tiles_in(&self.places, &grid, low, high).collect()
        } else {
            let (own, half) = (&self.covers[body].tiles, (high - low) * 0.5);
            let reach = half.length() + build::margin(&grid);
            let is_near = |key: &TileKey| grid.is_near(*key, low + half, reach);
            let is_there = |key: &&TileKey| !reach.is_finite() || is_near(key);
            own.iter().filter(is_there).copied().collect()
        };
        tiles.into_iter().map(|key| (body, key)).collect()
    }

    /// Mark the tiles over ground that changed. Where someone dug they are
    /// built first; ground that is new altogether takes its turn.
    fn mark_ground(&mut self, changed: &[(Option<Entity>, Region)], settle: Duration) {
        let mut dug = false;
        for body in 0..self.bodies.len() {
            for &(planet, region) in changed {
                let tiles = self.tiles(body, (planet, region.min, region.max));
                if region.min.is_finite() {
                    self.dug.extend(tiles);
                    dug = true;
                } else {
                    self.dirty.extend(tiles);
                }
            }
        }
        if dug {
            self.dug_due = Some(Instant::now() + settle);
        }
    }

    /// Look again at the tiles around those who walk where a liquid moves.
    fn mark_flowing(&mut self, world: &World, navigation: &Navigation) {
        profiling::profile_scope!("NPCs::FlowingWater");
        let mut cubes = HashSet::new();
        for (_, npc, agent) in attachments::enabled_components::<NavAgentComponent>(world) {
            let at = world_matrix_of(world, npc).map(|matrix| matrix.w_axis.truncate());
            let on = at.and_then(|at| Some((navigation.index_at(&agent.body, at)?, at)));
            if let Some((body, at)) = on.filter(|&(body, _)| self.minds_water(body)) {
                let ground = &navigation.bodies[body].ground;
                cubes.insert((body, Cube::new(ground.to_space(at), false).at));
            }
        }
        let reach = DVec3::splat(CUBE);
        for (body, at) in cubes {
            let middle = DVec3::from_array(at.map(|n| n as f64 * CUBE));
            let there = navigation.bodies[body].to_world(middle);
            let mut live = self.waters.now.live.iter();
            if live.any(|live| live.is_near(there, 2.0 * CUBE)) {
                let planet = self.bodies[body].planet();
                let tiles = self.tiles(body, (planet, middle - reach, middle + reach));
                self.dirty.extend(tiles);
            }
        }
    }

    /// Whether the navmesh of a body is another where there is water.
    fn minds_water(&self, body: usize) -> bool {
        let minds = |body: &For| body.in_water != InWater::Walks;
        !self.waters.now.is_empty() && self.bodies.get(body).is_some_and(minds)
    }

    /// Read what changed since the last frame.
    fn notice(&mut self, world: &World, playing: bool) {
        if self.cursors.is_empty() || world.revision() < self.revision {
            self.restart(world, playing);
        }
        self.revision = world.revision();
        let mut changes = Vec::new();
        let mut lost = false;
        let mut any = false;
        // Objects that were given a component, and those given a body.
        let (mut given, mut bodies) = (HashSet::new(), HashSet::new());
        for (follows, cursor) in &mut self.cursors {
            changes.clear();
            lost |= world.read_changes(cursor, &mut changes) == ChangeRead::Overflowed;
            for change in &changes {
                match follows {
                    // An object moved, or was put under another: the
                    // colliders on it and under it move along, and one above
                    // it shows something else.
                    Follows::Places => {
                        any = true;
                        self.reshown.insert(change.entity);
                    }
                    // A component came, went or was switched.
                    Follows::Attached => {
                        let class = attachments::meta(world, change.entity)
                            .map(|meta| meta.class_name.as_str());
                        if change.kind == ComponentChangeKind::Inserted {
                            let owner = attachments::owner_of(world, change.entity);
                            given.extend(owner);
                            bodies.extend(owner.filter(|_| class.is_some_and(solids::is_body)));
                        }
                        if self.known.contains_key(&change.entity)
                            || self.unread.contains(change.entity)
                            || class == Some(COLLIDER)
                        {
                            any = true;
                            self.changed.insert(change.entity);
                        }
                    }
                    Follows::Colliders => {
                        any = true;
                        self.changed.insert(change.entity);
                    }
                    // A body started or stopped moving what is on it.
                    Follows::Bodies => {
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
        any |= self.show_again(world, given, false);
        if !bodies.is_empty() {
            // A cell may bring a crate's collider before its body.
            let is_on = |known: &Known| {
                let mut on = bodies.iter();
                on.any(|&body| is_under(world, known.owner, body))
            };
            let on = self.known.iter().filter(|(_, known)| is_on(known));
            self.changed.extend(on.map(|(&instance, _)| instance));
            any = true;
        }
        if lost {
            self.restart(world, playing);
            any = true;
        }
        if any && playing {
            // Cells may come one after the other for minutes: a scan that
            // waits for the last of them comes too late.
            self.due.get_or_insert(Instant::now() + SETTLE);
        } else if any {
            self.due = Some(Instant::now() + if self.scanned { SETTLE } else { Duration::ZERO });
        }
    }

    /// Take again what the objects of colliders show that `given` are among, or
    /// under: a cell gives its objects their components one after the other, so
    /// a house may be read before all of its parts are there. With `only_arrived`
    /// the colliders the level began with stay as they are. Whether there are any.
    fn show_again(&mut self, world: &World, given: HashSet<Entity>, only_arrived: bool) -> bool {
        if given.is_empty() || only_arrived && self.arrived.is_empty() {
            return false;
        }
        let mut above = HashSet::new();
        for object in given {
            let mut at = Some(object);
            for _ in 0..MAX_DEPTH {
                // The rest of the way up is known with it.
                let Some(object) = at.filter(|&object| above.insert(object)) else {
                    break;
                };
                at = world.get::<Parent>(object).map(|parent| parent.0);
            }
        }
        let mut any = false;
        for (&instance, known) in &mut self.known {
            let is_followed = !only_arrived || self.arrived.contains(&instance);
            if is_followed && solids::shows(&known.collider) && above.contains(&known.owner) {
                any = true;
                known.arrives = true;
                self.to_show.insert(instance);
            }
        }
        if any {
            self.wait_for_meshes(true);
        }
        any
    }

    /// The colliders that stand where they were read, those of them that are
    /// `wanted`, each with the planet it is on.
    fn stands(
        &self,
        wanted: impl Fn(Entity) -> bool,
    ) -> impl Iterator<Item = (Option<Entity>, Arc<Solid>, DVec3, DVec3)> {
        self.known.iter().filter_map(move |(&instance, known)| {
            if known.is_carried || !wanted(instance) {
                return None;
            }
            let (solid, _, low, high) = known.solid.as_ref()?;
            Some((known.planet, solid.clone(), *low, *high))
        })
    }

    /// Read which colliders came to a playing level that does not stream, or left
    /// it: open space follows them, the navmesh does not.
    fn notice_arrivals(&mut self, world: &World) {
        let Some(cursor) = &mut self.arrivals else {
            return;
        };
        let mut changes = Vec::new();
        let mut new = HashSet::new();
        // Objects that were given a component.
        let mut given = HashSet::new();
        if world.read_changes(cursor, &mut changes) == ChangeRead::Overflowed {
            new.extend(colliders(world).chain(self.known.keys().copied()));
        }
        for change in changes {
            if change.kind == ComponentChangeKind::Inserted {
                given.extend(attachments::owner_of(world, change.entity));
            }
            let meta = attachments::meta(world, change.entity);
            let is_one = meta.is_some_and(|meta| meta.class_name == COLLIDER);
            if is_one || self.known.contains_key(&change.entity) {
                new.insert(change.entity);
            }
        }
        let any = self.show_again(world, given, true) || !new.is_empty();
        self.arrived.extend(&new);
        self.changed.extend(new);
        if any {
            self.due.get_or_insert(Instant::now() + SETTLE);
        }
    }

    /// Read the level from the start.
    fn restart(&mut self, world: &World, playing: bool) {
        let attached = world.open_change_cursor::<ComponentOwner>();
        self.cursors = vec![(Follows::Attached, attached)];
        let mut classes = vec![(Follows::Colliders, COLLIDER)];
        if !playing {
            // In a game something moves in every frame, and the navmesh does
            // not follow it.
            let moved = world.open_change_cursor_coalesced::<Transform>();
            let hung = world.open_change_cursor::<Parent>();
            self.cursors.push((Follows::Places, moved));
            self.cursors.push((Follows::Places, hung));
            classes.push((Follows::Bodies, "RigidBodyComponent"));
        }
        for (follows, class) in classes {
            if let Some(component) = component_id_for_class(class) {
                let cursor = world.open_change_cursor_id(component);
                self.cursors.push((follows, cursor));
            }
        }
        self.changed = colliders(world)
            .chain(self.known.keys().copied())
            .chain(self.unread.instances())
            .collect();
        self.reshown.clear();
        self.to_show.clear();
        self.due = Some(Instant::now());
    }

    /// Bring what is known of the colliders up to date and mark the tiles
    /// that changed. A game does it some at a time; `due` is set when there are
    /// more.
    fn scan(&mut self, world: &World, playing: bool) {
        profiling::profile_scope!("NPCs::ReadColliders");
        let mut touched: Vec<(Entity, Touched)> = Vec::new();
        let mut remake: HashSet<Entity> = HashSet::new();
        let mut files = Files::default();
        let mut own_parts = HashSet::new();
        let is_new = !self.changed.is_empty();
        let is_running = playing && self.scanned;
        let mut changed = std::mem::take(&mut self.changed).into_iter();
        let at_once = if is_running { READ_AT_ONCE } else { usize::MAX };
        for instance in changed.by_ref().take(at_once) {
            // A game's author has no panel to read it in.
            #[cfg(feature = "editor")]
            let mut unread = None;
            let now = world
                .is_alive(instance)
                .then(|| solids::read(world, instance))
                .flatten();
            let is_carried = now.is_some() && solids::is_carried(world, instance);
            let now = now.filter(|_| self.reads_carried || !is_carried);
            let place = attachments::owner_of(world, instance)
                .and_then(|owner| Some((owner, solids::placed(world, owner)?)));
            match (now, place) {
                (Some(collider), Some((owner, placed))) => {
                    let known = self.known.entry(instance).or_insert_with(|| {
                        let (planet, at) = on_ground(&self.planets, placed);
                        Known {
                            collider,
                            scale: Vec3::ONE,
                            owner,
                            placed,
                            frame: None,
                            planet,
                            at,
                            shown: None,
                            file: None,
                            arrives: false,
                            solid: None,
                            is_carried,
                        }
                    });
                    known.is_carried = is_carried;
                    (known.collider, known.owner) = (collider, owner);
                    known.scale = solids::scale_of(world, owner);
                    known.is_moved(&self.planets, placed);
                    known.stands_in_frame(world, &self.planets);
                    known.arrives = solids::shows(&known.collider);
                    if known.arrives {
                        self.to_show.insert(instance);
                        own_parts.insert(owner);
                    }
                    known.file = solids::named_file(world, instance, &known.collider);
                    if let Some(path) = &known.file {
                        known.shown = files.triangles(path, known.scale);
                        #[cfg(feature = "editor")]
                        {
                            unread = known
                                .shown
                                .is_none()
                                .then(|| solids::unread(world, instance))
                                .flatten();
                        }
                    }
                    remake.insert(instance);
                }
                _ => {
                    let known = self.known.remove(&instance);
                    // What leaves with its cell comes back with it, but elsewhere
                    // when it is part of something that went on meanwhile.
                    let is_left_behind = known
                        .as_ref()
                        .is_some_and(|known| known.is_left_behind(world, &self.planets));
                    let is_out = playing && !world.is_alive(instance) && !is_left_behind;
                    if let Some(at) = known.and_then(|known| known.bounds()) {
                        if is_out {
                            self.touched.push(at);
                        } else {
                            touched.push((instance, at));
                        }
                    }
                }
            }
            #[cfg(feature = "editor")]
            self.unread.set(instance, unread);
        }
        self.changed = changed.collect();
        self.unread.publish();
        if is_running {
            // What is above them was perhaps taken with their parts.
            self.show_again(world, own_parts, !self.arrived.is_empty());
        }
        // What stands on an object that moved moves; what is made from one
        // under it changes shape.
        let moved = std::mem::take(&mut self.reshown);
        if !moved.is_empty() {
            for (&instance, known) in &mut self.known {
                let placed = solids::placed(world, known.owner);
                if placed.is_some_and(|placed| known.is_moved(&self.planets, placed)) {
                    remake.insert(instance);
                }
                let scale = solids::scale_of(world, known.owner);
                if scale != known.scale {
                    known.scale = scale;
                    if solids::shows(&known.collider) {
                        self.to_show.insert(instance);
                    }
                    if let Some(path) = &known.file {
                        known.shown = files.triangles(path, scale);
                        remake.insert(instance);
                    } else if let Some(collider) =
                        solids::read(world, instance).filter(|collider| *collider != known.collider)
                    {
                        known.collider = collider;
                        remake.insert(instance);
                    }
                }
                if solids::shows(&known.collider)
                    && (known.may_show_more()
                        || moved.iter().any(|&object| {
                            object != known.owner && is_under(world, object, known.owner)
                        }))
                {
                    self.to_show.insert(instance);
                }
            }
        }
        let at_once = if is_running { SHOW_AT_ONCE } else { usize::MAX };
        self.take_shown(world, at_once, &mut remake);
        for instance in remake {
            let Some(known) = self.known.get_mut(&instance) else {
                continue;
            };
            let stamp = |known: &Known| known.solid.as_ref().map(|(_, stamp, ..)| *stamp);
            let (before, was) = (stamp(known), known.bounds());
            known.make();
            if stamp(known) != before {
                let now = known.bounds();
                touched.extend(was.into_iter().chain(now).map(|at| (instance, at)));
            }
        }
        self.wait_for_meshes(is_new);
        if !self.is_reading() {
            self.dirty.append(&mut self.later);
        }
        if !self.changed.is_empty() || !self.to_show.is_empty() {
            self.due = Some(Instant::now());
        }
        for body in 0..self.bodies.len() {
            for &(instance, touched) in &touched {
                let tiles = self.tiles(body, touched);
                // The navmesh of a playing level is the one it was saved with,
                // until the level streams.
                if self.arrived.contains(&instance) {
                    self.left.extend(tiles);
                } else {
                    self.dirty.extend(tiles);
                }
            }
        }
        // Those that wait for the next tick are not known yet.
        self.arrived.retain(|instance| {
            self.known.contains_key(instance) || self.changed.contains(instance)
        });
        self.touched.extend(touched.into_iter().map(|(_, at)| at));
    }

    /// Whether there are colliders whose shape is not known yet.
    fn is_reading(&self) -> bool {
        let is_unread = !self.changed.is_empty() || !self.to_show.is_empty();
        is_unread || self.known.values().any(|known| known.arrives)
    }

    /// Take what the objects of the next colliders in `to_show` show, and add
    /// these to `remake`. A house of which something is still loading stays as it
    /// is: half a house is walked through.
    fn take_shown(&mut self, world: &World, at_once: usize, remake: &mut HashSet<Entity>) {
        let mut all = std::mem::take(&mut self.to_show).into_iter();
        let mut asked = Vec::new();
        for instance in all.by_ref().take(at_once) {
            let known = self.known.get_mut(&instance);
            if let Some(known) = known.filter(|known| solids::shows(&known.collider)) {
                known.arrives = is_arriving(world, known.owner);
                if !known.arrives {
                    // They are where the object is now, not where it was read:
                    // its planet may have gone on since.
                    if let Some(placed) = solids::placed(world, known.owner) {
                        known.is_moved(&self.planets, placed);
                        known.stands_in_frame(world, &self.planets);
                    }
                    asked.push(instance);
                }
            }
        }
        self.to_show = all.collect();
        // To the ground, what a script moves is a part of what it is under.
        for is_carried in [false, true] {
            let asked = asked
                .iter()
                .filter_map(|one| Some((*one, self.known.get(one)?)));
            let asked = asked.filter(|(_, known)| known.is_carried == is_carried);
            let asked: Vec<(Entity, Entity, DMat4)> = asked
                .map(|(instance, known)| (instance, known.owner, known.placed))
                .collect();
            if asked.is_empty() {
                continue;
            }
            // Every owner has its own part of the level, so all are named.
            let owners = self.known.values().filter(|known| {
                (is_carried || !known.is_carried) && solids::shows(&known.collider)
            });
            let owners: HashSet<Entity> = owners.map(|known| known.owner).collect();
            for (instance, owner, placed) in asked {
                let triangles = solids::shown(world, &owners, owner, placed);
                if let Some(known) = self.known.get_mut(&instance) {
                    known.shown = (!triangles.is_empty()).then(|| Arc::new(triangles));
                    remake.insert(instance);
                }
            }
        }
    }

    /// Say when those that do not show everything yet are looked at again: twice
    /// as long after each time, and soon when something `is_new`, whose meshes
    /// may be there in a moment.
    fn wait_for_meshes(&mut self, is_new: bool) {
        if !self.known.values().any(Known::may_show_more) {
            self.look_again = None;
            return;
        }
        let now = Instant::now();
        let set = self.look_again.filter(|(at, _)| *at > now);
        let wait = match self.look_again {
            Some((_, wait)) if !is_new && set.is_some() => wait,
            Some((_, wait)) if !is_new => (wait * 2).min(LONGEST_WAIT),
            _ => LOOK_AGAIN,
        };
        // What arrives all the time must not put it off.
        let at = set.map_or(now + wait, |(at, _)| at.min(now + wait));
        self.look_again = Some((at, wait));
    }

    /// Follow the navmesh components: new boxes need tiles, old ones do not.
    fn follow_places(&mut self, navigation: &RwLock<Navigation>) {
        let now = navigation.read();
        let bodies: Vec<For> = now.bodies.iter().map(ForBody::kind).collect();
        let boxes = |places: &HashMap<Entity, Covered>| -> HashMap<Entity, (DVec3, DVec3, String)> {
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
        self.fit_due = Some(Instant::now());
        let same_bodies = bodies == self.bodies;
        self.bodies = bodies;
        let before = std::mem::replace(&mut self.places, now.places.clone());
        drop(now);
        if !same_bodies {
            // What is being built is for the bodies as they were.
            self.dirty.clear();
            self.left.clear();
            self.later.clear();
            self.own.clear();
            self.dug.clear();
            self.newest.clear();
            self.unknown.clear();
            self.covers.clear();
            self.covers.resize_with(self.bodies.len(), Cover::default);
            self.covered = None;
        }
        let level = self.bodies.iter().enumerate();
        for (index, body) in level.filter(|(_, body)| body.planet.is_none()) {
            let grid = body.grid();
            let changed = |instance: &Entity, place: &Covered, other: &HashMap<Entity, Covered>| {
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
    fn start(&mut self, navigation: &RwLock<Navigation>, playing: bool) {
        let now = Instant::now();
        if self.digging.is_none() && self.dug_due.is_some_and(|due| due <= now) {
            let batch = take(&mut self.dug);
            if self.dug.is_empty() {
                self.dug_due = None;
            }
            self.digging = self.build(navigation, batch, playing, true);
        }
        let held = self.look_again.is_some() && self.hold.is_some_and(|until| now < until);
        if self.running.is_none() && !self.dirty.is_empty() && !held {
            let batch = self.take_dirty();
            self.running = self.build(navigation, batch, playing, false);
        }
    }

    /// The next tiles to look at. Ground comes to planets while people walk:
    /// there it is a few at a time, the nearest first.
    fn take_dirty(&mut self) -> Vec<(usize, TileKey)> {
        if self.covers.iter().all(|cover| cover.order.is_empty()) {
            return take(&mut self.dirty);
        }
        let far = |&(body, key): &(usize, TileKey)| self.covers[body].order.get(&key);
        let mut all: Vec<_> = self.dirty.iter().copied().collect();
        all.sort_by_key(|tile| far(tile).copied().unwrap_or(u32::MAX));
        all.truncate(FEW);
        for tile in &all {
            self.dirty.remove(tile);
        }
        all
    }

    /// Start a job for the tiles of `batch` that need one.
    fn build(
        &mut self,
        navigation: &RwLock<Navigation>,
        batch: Vec<(usize, TileKey)>,
        playing: bool,
        dug: bool,
    ) -> Option<Running> {
        let work = self.choose(navigation, batch, playing, dug);
        if work.is_empty() {
            return None;
        }
        self.jobs += 1;
        let number = self.jobs;
        self.newest
            .extend(work.iter().map(|work| ((work.body, work.key), number)));
        let ground = self.ground.reader();
        let (send, results) = channel();
        let around = Around {
            bodies: self.bodies.clone(),
            ground,
            liquids: self.waters.now.clone(),
        };
        spawn(work, around, send, playing);
        Some(Running {
            number,
            results: Mutex::new(results),
        })
    }

    fn choose(
        &mut self,
        navigation: &RwLock<Navigation>,
        batch: Vec<(usize, TileKey)>,
        playing: bool,
        dug: bool,
    ) -> Vec<Work> {
        profiling::profile_scope!("NPCs::ChooseTiles");
        let mut chosen = Vec::new();
        let mut gone = Vec::new();
        let near = near(&self.known, &self.bodies, &batch);
        let is_reading = playing && self.is_reading();
        {
            let now = navigation.read();
            for (index, key) in batch {
                let Some(kind) = self.bodies.get(index) else {
                    continue;
                };
                let (grid, planet) = (kind.grid(), kind.planet());
                let within: Vec<(DVec3, DVec3)> = if planet.is_some() {
                    let all = DVec3::splat(BOTTOMLESS);
                    let is_covered = self.covers[index].tiles.contains(&key);
                    is_covered.then_some((-all, all)).into_iter().collect()
                } else {
                    let own = |place: &&Covered| {
                        place.component.is_for(&kind.name) && touches(&grid, place, key)
                    };
                    let own = self.places.values().filter(own);
                    own.map(|place| part_of(place, &grid, key)).collect()
                };
                if within.is_empty() {
                    gone.push((index, key));
                    continue;
                }
                let (low, high) = build::reach(&grid, key);
                let built = now.stamp_of(index, key);
                // A saved tile that is out stays as saved until it comes, unless
                // its ground was changed.
                if !dug && built.is_some_and(|(_, is_out)| is_out) {
                    self.unlooked.insert((index, key));
                    continue;
                }
                let lacks = |area: &Area| area.touches(low.to_array(), high.to_array());
                // A game makes the best of a tile that nobody saved, and of
                // ground that play changed, and betters it as more comes.
                let is_own = built.is_none() || self.own.contains(&(index, key));
                let is_asked = playing && (dug || is_own);
                if is_asked && planet.is_none() {
                    self.own.insert((index, key));
                }
                if planet.is_none() && !is_asked && self.absent.iter().any(lacks) {
                    self.left.insert((index, key));
                    continue;
                }
                if planet.is_none() && !is_asked && is_reading {
                    self.later.insert((index, key));
                    continue;
                }
                let mut solids: Vec<(u64, Arc<Solid>)> = near
                    .iter()
                    .filter(|known| known.planet == planet)
                    .filter_map(|known| known.solid.as_ref())
                    .filter(|(_, _, from, to)| {
                        if planet.is_some() {
                            let half = (*to - *from) * 0.5;
                            let reach = half.length() + build::margin(&grid);
                            return grid.is_near(key, *from + half, reach);
                        }
                        from.x <= high.x && to.x >= low.x && from.z <= high.y && to.z >= low.y
                    })
                    .map(|(solid, stamp, ..)| (*stamp, solid.clone()))
                    .collect();
                solids.sort_by_key(|(stamp, _)| *stamp);
                let stamp = stamp(kind, &within, &solids);
                let before = built.map(|(stamp, _)| stamp);
                // Only the job can tell whether the ground and the water are
                // the same. One that is under way may still bring what is gone.
                let is_told = self.ground.has(planet)
                    || self.minds_water(index)
                    || self.newest.contains_key(&(index, key));
                if before != Some(stamp) || is_told {
                    chosen.push(Work {
                        body: index,
                        key,
                        stamp,
                        before,
                        solids: solids.into_iter().map(|(_, solid)| solid).collect(),
                        within,
                        at: planet.and_then(|planet| {
                            // One that is new has no sea yet.
                            let (then, now) = (&self.waters.planets, &self.planets);
                            let mut all = then.all().iter().chain(now.all());
                            Some(all.find(|on| on.object == planet)?.at)
                        }),
                    });
                }
            }
        }
        if !gone.is_empty() {
            let mut now = navigation.write();
            for (index, key) in gone {
                now.drop_built(index, key);
                self.unknown.remove(&(index, key));
                self.own.remove(&(index, key));
            }
        }
        chosen
    }

    fn take_results(&mut self, navigation: &RwLock<Navigation>) {
        for running in [&mut self.running, &mut self.digging] {
            let Some(Running { number, results }) = running else {
                continue;
            };
            let mut arrived = Vec::new();
            let done = loop {
                match results.get_mut().try_recv() {
                    Ok(result) => arrived.push(result),
                    Err(TryRecvError::Empty) => break false,
                    Err(TryRecvError::Disconnected) => break true,
                }
            };
            // What a later job builds is newer.
            arrived.retain(|done| {
                let tile = (done.body, done.key);
                let newest = self.newest.get(&tile) == Some(number);
                if newest {
                    self.newest.remove(&tile);
                    if matches!(done.made, Made::Loading) {
                        self.unknown.insert(tile);
                    } else {
                        self.unknown.remove(&tile);
                    }
                }
                newest && !matches!(done.made, Made::Loading)
            });
            let new = arrived
                .iter()
                .filter(|done| matches!(done.made, Made::New(_)));
            self.built += new.count() as u64;
            if !arrived.is_empty() {
                let mut now = navigation.write();
                for Done {
                    kind,
                    key,
                    made,
                    screen,
                    ..
                } in arrived
                {
                    let index = now.bodies.iter().position(|body| body.kind() == kind);
                    let Some(index) = index else { continue };
                    if index == 0 {
                        now.set_screen(&kind.grid(), key, screen);
                    }
                    if let Made::New(built) = made {
                        now.set_built(index, key, built);
                    }
                }
            }
            if done {
                // A tile that panicked said nothing, and nobody waits for it.
                self.newest.retain(|_, job| job != number);
                *running = None;
            }
        }
    }
}

/// The colliders that may reach into a tile of `batch`: of a large level most
/// are far from all of them. On planets it takes every one.
fn near<'a>(
    known: &'a HashMap<Entity, Known>,
    bodies: &[For],
    batch: &[(usize, TileKey)],
) -> Vec<&'a Known> {
    let reaches = batch.iter().filter_map(|&(index, key)| {
        let kind = bodies.get(index)?;
        let is_level = kind.planet().is_none();
        is_level.then(|| build::reach(&kind.grid(), key))
    });
    let over = reaches.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    let is_near = |known: &&Known| {
        let Some((_, _, from, to)) = &known.solid else {
            return false;
        };
        !known.is_carried
            && (known.planet.is_some()
                || over.is_some_and(|(low, high)| {
                    from.x <= high.x && to.x >= low.x && from.z <= high.y && to.z >= low.y
                }))
    };
    known.values().filter(is_near).collect()
}

/// The box in the world that a navmesh on an object at `at` was saved with. It
/// is a little smaller: what rounding adds must not cost another step.
fn saved_box(at: DVec3, navmesh: &NavmeshComponent) -> (DVec3, DVec3) {
    let middle = at + Vec3::from(navmesh.middle).as_dvec3();
    let half = Vec3::from(navmesh.size).as_dvec3() * 0.5;
    (middle - half + ROUNDING, middle + half - ROUNDING)
}

/// The part of a navmesh's box a tile is built from. One that fits the level
/// grows with it, which is nothing to the tiles inside.
fn part_of(place: &Covered, grid: &Grid, key: TileKey) -> (DVec3, DVec3) {
    if !place.component.fits_level {
        return (place.low, place.high);
    }
    let (low, high) = build::reach(grid, key);
    (
        DVec3::new(low.x.max(place.low.x), -BOTTOMLESS, low.y.max(place.low.z)),
        DVec3::new(
            high.x.min(place.high.x),
            BOTTOMLESS,
            high.y.min(place.high.z),
        ),
    )
}

/// The first tiles of `from`, taken out of it.
fn take(from: &mut BTreeSet<(usize, TileKey)>) -> Vec<(usize, TileKey)> {
    std::iter::from_fn(|| from.pop_first())
        .take(BATCH)
        .collect()
}

/// The tiles under the part of a box that a navmesh is over.
fn tiles_in<'a>(
    places: &'a HashMap<Entity, Covered>,
    grid: &'a Grid,
    low: DVec3,
    high: DVec3,
) -> impl Iterator<Item = TileKey> + 'a {
    places.values().flat_map(move |place| {
        let (low, high) = (low.max(place.low), high.min(place.high));
        let over = low.x <= high.x && low.z <= high.z;
        over.then(|| build::tiles_touching(grid, low, high))
            .into_iter()
            .flatten()
    })
}

/// What tiles are built from besides what each has of its own.
struct Around {
    bodies: Vec<For>,
    ground: Reader,
    liquids: Arc<Liquids>,
}

/// Do `work` off the frame: as a task of the editor, or among a game's own
/// background work.
fn spawn(work: Vec<Work>, around: Around, send: Sender<Done>, playing: bool) {
    #[cfg(feature = "editor")]
    if !playing {
        use editor_task_queue::{TaskDescription, TaskDuration};
        let title = match work.len() {
            1 => "Update navmesh (1 tile)".to_owned(),
            count => format!("Update navmesh ({count} tiles)"),
        };
        editor_task_queue::global().submit(
            TaskDescription::new(title, "navmesh", TaskDuration::Short),
            move |task| {
                let (stop, tell) = (|| task.is_cancelled(), |why| task.error(why));
                match make_all(work, &around, &send, stop, tell) {
                    0 => Ok(()),
                    failed => Err(format!("{failed} tiles could not be built")),
                }
            },
        );
        return;
    }
    let _ = playing;
    editor_task_queue::pools::spawn_background(move || {
        let tell = |why| tracing::warn!("{why}");
        make_all(work, &around, &send, || false, tell);
    });
}

/// Build what of `work` is not up to date, and say how many failed.
fn make_all(
    work: Vec<Work>,
    around: &Around,
    send: &Sender<Done>,
    stop: impl Fn() -> bool + Sync,
    tell: impl Fn(String) + Sync,
) -> usize {
    work.into_par_iter()
        .filter(|work| {
            if stop() {
                return false;
            }
            let kind = &around.bodies[work.body];
            let mut screen = None;
            let made = make(work, kind, around, &mut screen);
            if let Err(error) = &made {
                tell(error.to_string());
            }
            let failed = made.is_err();
            let _ = send.send(Done {
                body: work.body,
                kind: kind.clone(),
                key: work.key,
                made: made.unwrap_or_else(|_| {
                    Made::New(Built {
                        stamp: work.stamp,
                        tile: None,
                    })
                }),
                screen,
            });
            failed
        })
        .count()
}

/// The tile as it is now, and what the ground in it hides.
fn make(
    work: &Work,
    kind: &For,
    Around {
        ground, liquids, ..
    }: &Around,
    screen: &mut Option<Arc<Screen>>,
) -> Result<Made, BuildError> {
    let grid = kind.grid();
    let mut stamp = work.stamp;
    let mut columns = None;
    if ground.has(kind.planet()) {
        let Some(read) = ground.columns(&grid, work.key, kind.planet()) else {
            return Ok(Made::Loading);
        };
        // Beside the ground a tile is what it is without any.
        if !read.is_empty() {
            stamp = with_ground(stamp, &read);
            if work.body == 0 {
                *screen = Screen::of(&read, &grid).map(Arc::new);
            }
            columns = Some(read);
        }
    }
    let bounds = work.solids.iter().filter_map(|solid| solid.bounds());
    let top = bounds.map(|(_, high)| work.at.map_or(high.y, |_| 0.0));
    let water = Near::new(
        liquids,
        kind.in_water,
        (&grid, work.key),
        work.at,
        columns.as_ref(),
        top.reduce(f64::max),
    );
    if let Some(water) = &water {
        let mut hash = Hash::default();
        hash.write(&stamp.to_le_bytes());
        for number in &water.numbers {
            hash.write(&number.to_le_bytes());
        }
        stamp = hash.finish();
    }
    if work.before == Some(stamp) {
        return Ok(Made::Same);
    }
    let depths = waters::depths(liquids, work.at);
    let water = water.as_ref().map(|near| Water {
        depths: &depths,
        levels: &near.levels,
        is_swum: kind.in_water == InWater::Swims,
    });
    let solids = work.solids.iter().map(|solid| &**solid);
    let within = &work.within;
    let tile = build::tile(
        &kind.body,
        &grid,
        work.key,
        solids,
        Under {
            ground: columns.as_ref(),
            water: water.as_ref(),
        },
        &[],
        within,
    )?;
    Ok(Made::New(Built {
        stamp,
        tile: tile.map(Arc::new),
    }))
}

/// The builder of a playing level, beside its navigation.
struct Playing(Arc<Mutex<NavmeshBuilder>>);

/// A game's frame: read the level's tiles, follow its areas and links, the
/// ground where it changes, and the colliders that come and go in a level that
/// streams or that someone flies or swims in. A multiplayer client needs none of
/// it: its server moves the NPCs.
pub fn play(world: &mut World) {
    if !has_authority(world) {
        return;
    }
    let Some(navigation) = navigation::follow_as(world, true) else {
        return;
    };
    let known = world.query::<&Playing>().next();
    let builder = match known.map(|(_, playing)| playing.0.clone()) {
        Some(builder) => builder,
        None => {
            let Some((home, _)) = world.query::<&NavigationHere>().next() else {
                return;
            };
            let builder = Arc::<Mutex<NavmeshBuilder>>::default();
            world.insert(home, Playing(builder.clone()));
            builder
        }
    };
    builder.lock().work(world, &navigation);
}

impl Subsystem for NavmeshBuilder {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn simulate_a(&mut self, world: &mut World, _witness: &pulsar_scenedb::phase::SimulateA) {
        // A game brings its own (`play`).
        if !navigation::of(world).is_some_and(|navigation| navigation.read().playing) {
            self.update(world);
        }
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

/// The rigid frame that `object` is under, or is itself.
fn frame_of(world: &World, object: Entity) -> Option<Entity> {
    let mut at = object;
    for _ in 0..MAX_DEPTH {
        if world.get::<RigidFrame>(at).is_some() {
            return Some(at);
        }
        at = world.get::<Parent>(at)?.0;
    }
    None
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

fn stamp(kind: &For, within: &[(DVec3, DVec3)], solids: &[(u64, Arc<Solid>)]) -> u64 {
    let body = &kind.body;
    let mut hash = Hash::default();
    hash.write(&[REVISION]);
    for number in [body.radius, body.height, body.step, body.slope, kind.detail] {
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

/// The stamp of a tile over ground.
fn with_ground(stamp: u64, ground: &Columns) -> u64 {
    let mut hash = Hash::default();
    hash.write(&stamp.to_le_bytes());
    for number in ground.numbers() {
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
        match folder.and_then(|()| engine_fs::virtual_fs::save_file(&path, &bytes)) {
            Ok(()) => written.push(navmesh.tiles_asset.to_string()),
            Err(error) => {
                tracing::error!("the navmesh {} could not be saved: {error}", path.display())
            }
        }
    }
    written
}

/// Whether [`save`] would write a navmesh file.
pub fn has_unsaved(world: &World) -> bool {
    let Some(navigation) = navigation::of(world) else {
        return false;
    };
    let Some(root) = engine_state::get_project_path() else {
        return false;
    };
    let navigation = navigation.read();
    attachments::enabled_components::<NavmeshComponent>(world)
        .into_iter()
        .any(|(instance, _, navmesh)| {
            let Some(bytes) = navigation.to_file(instance) else {
                return false;
            };
            let asset = navmesh.tiles_asset.trim();
            asset.is_empty()
                || engine_fs::virtual_fs::read_file(&Path::new(&root).join(asset))
                    .map_or(true, |saved| saved != bytes)
        })
}

impl Navigation {
    /// The tiles under one navmesh component, as its file holds them. `None`
    /// before any is built.
    fn to_file(&self, instance: Entity) -> Option<Vec<u8>> {
        // A game has a part of its tiles only: that is no file.
        if self.saved.is_some() {
            return None;
        }
        let place = self.places.get(&instance)?;
        let bodies: Vec<file::Built> = self
            .bodies
            .iter()
            .filter(|body| body.planet().is_none() && place.component.is_for(&body.name))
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

#[cfg(test)]
pub(crate) mod tests;
