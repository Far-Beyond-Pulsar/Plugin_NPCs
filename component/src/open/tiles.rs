//! Builds the tiles of open space that those who fly or swim are near to, and
//! will be, behind the frames.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use glam::DVec3;
use npcs_nav::build::{self, Solid};
use npcs_nav::open::OpenTile;
use npcs_nav::{Grid, TileKey};
use parking_lot::{Mutex, RwLock};
use pulsar_liquids::{Liquids, Pool};
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{Placement, Region};
use rayon::prelude::*;

use super::{Kind, Movement, Open, State, Wanted, along};
use crate::agent::{self, MoverPath, NavAgentComponent};
use crate::ground::{Ground, Reader};
use crate::navigation::Navigation;
use crate::waters;

/// How often it is looked at where they all are.
const LOOK: Duration = Duration::from_millis(200);
/// Tiles this near to one of them are there, metres, and those along so much of
/// its way.
const AROUND: f64 = 24.0;
const ALONG: f64 = 256.0;
/// Looks around in a row in which nobody was near a tile, after which it goes.
const LET_GO: u32 = 50;
/// Tiles that one job builds: the next one knows who is where by then.
const BATCH: usize = 64;
/// When a tile is tried again whose ground was still loading, though nobody
/// said that it is there.
const TRY_AGAIN: Duration = Duration::from_secs(2);
/// When a tile in a liquid that moves is looked at again.
const FLOWS: Duration = Duration::from_secs(4);

/// The level's colliders, by where they are.
#[derive(Default)]
pub(crate) struct Stands {
    all: Vec<Stand>,
    /// Those of the level in each square, and those that are in very many.
    squares: HashMap<[i32; 2], Vec<u32>>,
    large: Vec<u32>,
}

struct Stand {
    planet: Option<Entity>,
    solid: Arc<Solid>,
    low: DVec3,
    high: DVec3,
}

/// The side of a square, metres, and how many a collider is in before it is a
/// large one.
const SQUARE: f64 = 32.0;
const MANY: i64 = 64;

impl Stands {
    pub fn new(all: impl Iterator<Item = (Option<Entity>, Arc<Solid>, DVec3, DVec3)>) -> Self {
        let mut stands = Self::default();
        for (planet, solid, low, high) in all {
            let number = stands.all.len() as u32;
            let (from, to) = (square(low), square(high));
            let sides = [0, 1].map(|axis| i64::from(to[axis]) - i64::from(from[axis]) + 1);
            if planet.is_some() || sides[0] * sides[1] > MANY {
                stands.large.push(number);
            } else {
                for x in from[0]..=to[0] {
                    for z in from[1]..=to[1] {
                        stands.squares.entry([x, z]).or_default().push(number);
                    }
                }
            }
            stands.all.push(Stand {
                planet,
                solid,
                low,
                high,
            });
        }
        stands
    }

    /// Those that reach into a tile.
    fn of(&self, planet: Option<Entity>, grid: &Grid, key: TileKey) -> Vec<&Solid> {
        let mut near: Vec<u32> = self.large.clone();
        let (low, high) = build::reach(grid, key);
        if planet.is_none() {
            let (from, to) = (
                square(DVec3::new(low.x, 0.0, low.y)),
                square(DVec3::new(high.x, 0.0, high.y)),
            );
            let squares = (from[0]..=to[0]).flat_map(|x| (from[1]..=to[1]).map(move |z| [x, z]));
            near.extend(squares.filter_map(|at| self.squares.get(&at)).flatten());
            near.sort_unstable();
            near.dedup();
        }
        let near = near.into_iter().map(|number| &self.all[number as usize]);
        let near = near
            .filter(|stand| stand.planet == planet && touches(grid, key, stand.low, stand.high));
        near.map(|stand| &*stand.solid).collect()
    }
}

fn square(at: DVec3) -> [i32; 2] {
    [at.x, at.z].map(|metres| (metres / SQUARE).floor() as i32)
}

/// Whether a box in space reaches into a tile.
fn touches(grid: &Grid, key: TileKey, low: DVec3, high: DVec3) -> bool {
    if grid.ball.is_some() {
        let half = (high - low) * 0.5;
        let reach = half.length() + build::margin(grid);
        return !reach.is_finite() || grid.is_near(key, low + half, reach);
    }
    let (from, to) = build::reach(grid, key);
    low.x <= to.x && high.x >= from.x && low.z <= to.y && high.z >= from.y
}

struct Running(Mutex<Receiver<Done>>);

struct Done {
    kind: Kind,
    key: TileKey,
    /// `None` while its ground is still loading.
    tile: Option<OpenTile>,
}

/// What is asked for in one look around: how far off each tile is, metres.
type Asked = Vec<(Kind, HashMap<TileKey, f32>)>;

/// Keeps the open space of a playing level.
#[derive(Default)]
pub(crate) struct Tiles {
    round: u32,
    looked: Option<Instant>,
    running: Option<Running>,
    pub stands: Arc<Stands>,
    /// Those that a script moves, or has moved.
    pub moving: Arc<Stands>,
    /// The liquids that lie still, as the tiles were built with them.
    pools: Vec<Pool>,
}

/// Whether any agent of `world` goes through open space.
pub(crate) fn is_needed(world: &World) -> bool {
    let mut agents = world.query::<&NavAgentComponent>();
    agents.any(|(_, agent)| swims(agent).is_some())
}

/// Whether the open space that an agent goes through is a liquid; `None` for
/// one that goes through none.
pub(crate) fn swims(agent: &NavAgentComponent) -> Option<bool> {
    match agent.movement {
        Movement::Flying => Some(false),
        Movement::Swimming => Some(true),
        Movement::Walking => (agent.mover_path == MoverPath::Open).then_some(false),
    }
}

impl Tiles {
    /// One frame's work. `changed` is where the ground or the colliders did.
    pub fn follow(
        &mut self,
        world: &World,
        navigation: &RwLock<Navigation>,
        ground: &Ground,
        changed: impl Iterator<Item = (Option<Entity>, Region)>,
        can_build: bool,
    ) {
        for (planet, region) in changed {
            let mut now = navigation.write();
            for open in now
                .open
                .iter_mut()
                .filter(|open| open.kind.planet() == planet)
            {
                let grid = open.ground.grid;
                for (&key, tile) in &mut open.tiles {
                    if touches(&grid, key, region.min, region.max) {
                        tile.state = State::Due;
                    }
                }
            }
        }
        self.take_results(navigation);
        let now = Instant::now();
        if self.looked.is_none_or(|looked| now >= looked + LOOK) {
            self.looked = Some(now);
            self.look(world, navigation);
        }
        if can_build && self.running.is_none() {
            self.start(world, navigation, ground);
        }
    }

    /// See who is where, and what they will need.
    fn look(&mut self, world: &World, navigation: &RwLock<Navigation>) {
        profiling::profile_scope!("NPCs::OpenSpace");
        self.round += 1;
        let asked = ask(world, &navigation.read());
        if asked.is_empty() && navigation.read().open.is_empty() {
            return;
        }
        let mut navigation = navigation.write();
        let navigation = &mut *navigation;
        for (kind, tiles) in asked {
            let known = navigation.open.iter().position(|open| open.kind == kind);
            let at = known.unwrap_or_else(|| {
                navigation.open.push(Open::new(kind));
                navigation.open.len() - 1
            });
            let open = &mut navigation.open[at];
            for (key, far) in tiles {
                let tile = open.tiles.entry(key).or_insert(Wanted {
                    round: 0,
                    far,
                    state: State::Due,
                });
                (tile.round, tile.far) = (self.round, far);
            }
        }
        for open in &mut navigation.open {
            let (space, round) = (&mut open.space, self.round);
            open.tiles.retain(|&key, tile| {
                let stays = round - tile.round < LET_GO;
                if !stays {
                    space.remove(key);
                }
                stays
            });
        }
        navigation.open.retain(|open| !open.tiles.is_empty());
        navigation.place_open();
    }

    fn take_results(&mut self, navigation: &RwLock<Navigation>) {
        let Some(Running(results)) = &mut self.running else {
            return;
        };
        let mut arrived = Vec::new();
        let done = loop {
            match results.get_mut().try_recv() {
                Ok(done) => arrived.push(done),
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        if done {
            self.running = None;
        }
        if arrived.is_empty() && !done {
            return;
        }
        let (mut navigation, now) = (navigation.write(), Instant::now());
        for Done { kind, key, tile } in arrived {
            let mut all = navigation.open.iter_mut();
            let Some(open) = all.find(|open| open.kind == kind) else {
                continue;
            };
            let Some(wanted) = open.tiles.get_mut(&key) else {
                continue;
            };
            // What changed while it was built is built once more.
            if wanted.state == State::Building {
                wanted.state = match tile {
                    Some(_) => State::Built(now),
                    None => State::Loading(now),
                };
            }
            if let Some(tile) = tile {
                open.insert(key, tile);
            }
        }
        if done {
            // No job is building any more. What still says so was lost to a panic,
            // which the pool has reported.
            for tile in navigation
                .open
                .iter_mut()
                .flat_map(|open| open.tiles.values_mut())
            {
                if tile.state == State::Building {
                    tile.state = State::Loading(now);
                }
            }
        }
    }

    /// Build the nearest tiles that are due.
    fn start(&mut self, world: &World, navigation: &RwLock<Navigation>, ground: &Ground) {
        if navigation.read().open.is_empty() {
            return;
        }
        let mut navigation = navigation.write();
        let any_swims = navigation.open.iter().any(|open| open.kind.swims);
        let liquids = if any_swims {
            Liquids::of(world)
        } else {
            Liquids::default()
        };
        let is_other = any_swims && liquids.still != self.pools;
        let mut due = Vec::new();
        for (number, open) in navigation.open.iter_mut().enumerate() {
            for (&key, tile) in &mut open.tiles {
                let is_due = match tile.state {
                    State::Due => true,
                    State::Building => false,
                    State::Loading(since) => since.elapsed() > TRY_AGAIN,
                    State::Built(since) => {
                        let flows = !liquids.live.is_empty() && since.elapsed() > FLOWS;
                        open.kind.swims && (is_other || flows)
                    }
                };
                if is_due {
                    tile.state = State::Due;
                    due.push((tile.round != self.round, tile.far, number, key));
                }
            }
        }
        if any_swims {
            self.pools.clone_from(&liquids.still);
        }
        if due.is_empty() {
            return;
        }
        due.sort_unstable_by(|a, b| {
            let order = (a.0, a.2, a.3).cmp(&(b.0, b.2, b.3));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(order)
        });
        due.truncate(BATCH);
        let work: Vec<Work> = (due.into_iter())
            .filter_map(|(.., number, key)| {
                let open = &mut navigation.open[number];
                open.tiles.get_mut(&key)?.state = State::Building;
                Some(Work {
                    kind: open.kind,
                    at: open.ground.at,
                    key,
                })
            })
            .collect();
        let (send, results) = channel();
        self.running = Some(Running(Mutex::new(results)));
        let ground = ground.reader();
        let stands = [self.stands.clone(), self.moving.clone()];
        editor_task_queue::pools::spawn_background(move || {
            make_all(work, &ground, &stands, &liquids, &send);
        });
    }
}

/// The tiles that each body needs now.
fn ask(world: &World, navigation: &Navigation) -> Asked {
    let mut asked: Asked = Vec::new();
    for (instance, object, agent) in attachments::enabled_components::<NavAgentComponent>(world) {
        let Some(swims) = swims(agent) else { continue };
        let Some(at) = world_matrix_of(world, object).map(|at| at.w_axis.truncate()) else {
            continue;
        };
        let kind = navigation.open_kind(&agent.body, swims, at);
        let number = asked.iter().position(|(known, _)| *known == kind);
        let number = number.unwrap_or_else(|| {
            asked.push((kind, HashMap::new()));
            asked.len() - 1
        });
        let (tiles, grid) = (&mut asked[number].1, kind.grid());
        let mut want = |key: TileKey, far: f64| {
            let known = tiles.entry(key).or_insert(far as f32);
            *known = known.min(far as f32);
        };
        let planet = navigation.planets.at(at).map(|planet| planet.at);
        let to_space = |at: DVec3| planet.map_or(at, |planet| planet.to_local(at));
        let from = to_space(at);
        around(&grid, from, &mut want);
        let ahead: Vec<DVec3> = agent::ahead(world, instance)
            .into_iter()
            .map(to_space)
            .collect();
        along(&grid, from, &ahead, ALONG, &mut want);
    }
    asked
}

/// The tiles near a place in space, each with how far off it is.
fn around(grid: &Grid, at: DVec3, want: &mut impl FnMut(TileKey, f64)) {
    if grid.ball.is_some() {
        for key in grid.near(at, AROUND) {
            want(key, (grid.away(key, at) - grid.tile_size()).max(0.0));
        }
        return;
    }
    let edge = DVec3::splat(AROUND);
    let (low, high) = (TileKey::at(grid, at - edge), TileKey::at(grid, at + edge));
    for z in low.z..=high.z {
        for x in low.x..=high.x {
            let key = TileKey { x, z };
            let off = (at - key.origin(grid)).with_y(0.0);
            let off = off - off.clamp(DVec3::ZERO, DVec3::splat(grid.tile_size()));
            want(key, off.length());
        }
    }
}

struct Work {
    kind: Kind,
    /// Where the planet is, for the liquids: they are told in the world.
    at: Placement,
    key: TileKey,
}

fn make_all(
    work: Vec<Work>,
    ground: &Reader,
    stands: &[Arc<Stands>],
    liquids: &Liquids,
    send: &Sender<Done>,
) {
    work.into_par_iter().for_each(|Work { kind, at, key }| {
        let _ = send.send(Done {
            tile: make(&kind, at, key, ground, stands, liquids),
            kind,
            key,
        });
    });
}

fn make(
    kind: &Kind,
    at: Placement,
    key: TileKey,
    ground: &Reader,
    stands: &[Arc<Stands>],
    liquids: &Liquids,
) -> Option<OpenTile> {
    let (grid, planet) = (kind.grid(), kind.planet());
    let columns = if ground.has(planet) {
        Some(ground.columns(&grid, key, planet)?)
    } else {
        None
    };
    let solids = stands.iter().flat_map(|all| all.of(planet, &grid, key));
    let depths = waters::depths(liquids, planet.map(|_| at));
    let depths = kind.swims.then_some(&depths as npcs_nav::open::Depths);
    Some(OpenTile::new(&grid, key, solids, columns.as_ref(), depths))
}
