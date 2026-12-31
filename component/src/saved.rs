//! The saved tiles of a level that plays, loaded and dropped by distance.
//!
//! The header and table of each `.navmesh` are read at the start and kept. A
//! `StreamGrid` decides which tiles are in memory: those within the project's
//! range of a streaming source, within [`AROUND_NPC`] of every NPC, and along
//! the way of each NPC that is going somewhere. They are read one by one off
//! the frame, the nearest first, and dropped once they are 1.15 times their
//! range away. Distances are level: how high something is takes no tile out.
//! A tile that play built again stays as it is now. A level whose tiles take
//! little ([`SMALL`]) has all of them, so that what asks for a way far from
//! everyone finds one.
//!
//! Where a way ends short while tiles are out, NPCs look further beside it
//! ([`Navigation::look_further`]), and last of all at every tile there is.
//!
//! The editor has no such thing: it keeps every tile ([`Navigation`] reads the
//! whole file there), and writes them back.

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use engine_backend::scene::level_streaming::sources::{StreamingSource, streaming_sources};
use glam::DVec3;
use npcs_nav::file::{self, Listed};
use npcs_nav::{Tile, TileKey};
use parking_lot::Mutex;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::stream::{
    self, Channel, ChannelConfig, ChunkId, FrameKey, Order, Outcome, Source, SourceKey, StreamGrid,
    Tag,
};
use pulsar_scenedb::{Entity, World};

use crate::agent::{self, NavAgentComponent};
use crate::navigation::{Built, For, Navigation, PLACED_PER_FRAME};
use crate::planets::{Ground, Planets};
use crate::spawner::SpawnerComponent;

/// Metres around every NPC that have tiles: they stay in the world when the
/// viewer leaves.
pub(crate) const AROUND_NPC: f64 = 96.0;
/// Metres beside an NPC's way that have tiles, and as far again each time it
/// has to look further. The last time it is everything.
const BESIDE_WAY: [f64; 3] = [32.0, 128.0, 512.0];
const EVERYWHERE: u8 = BESIDE_WAY.len() as u8;
/// Bytes of saved tiles that are in memory at most.
const LIMIT: u64 = 256 << 20;
/// Of a level whose tiles unpack to no more than this, all are in memory.
const SMALL: u64 = 32 << 20;
/// A tile unpacks to about this many times its bytes in the file, at most. A
/// guess: it only says whether all of a level fits.
const UNPACKS_TO: u64 = 8;
/// NPCs are told apart by the square of so many metres they are in.
const SQUARE: f64 = 32.0;
/// How often it is looked at where the NPCs are.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// The grid holds nothing but tiles, all in one frame at rest.
const TILES: Channel = Channel(0);
const LEVEL: FrameKey = FrameKey(0);

/// Where the bytes of a file are read from.
enum Bytes {
    /// A file that can be read in parts.
    At(PathBuf),
    /// One that cannot: its packed bytes are kept.
    Kept(Vec<u8>),
}

struct Opened {
    bytes: Arc<Bytes>,
    bodies: Vec<Listed>,
}

/// A saved tile.
struct Chunk {
    /// The navmesh component whose file has it.
    owner: Entity,
    body: usize,
    key: TileKey,
    stamp: u64,
    from: Arc<Bytes>,
    at: Range<u64>,
    /// What was read, while the grid has it.
    held: Option<Built>,
}

/// What came of reading a tile.
struct Unpacked {
    id: ChunkId,
    tile: Result<Option<Tile>, String>,
}

pub(crate) struct Saved {
    grid: StreamGrid,
    pub(crate) range: f64,
    pub(crate) limit: u64,
    /// See [`SMALL`].
    pub(crate) small: u64,
    /// The bodies the tiles are of, in the order of the navmeshes'.
    kinds: Vec<For>,
    opening: Vec<(Entity, Mutex<Receiver<Result<Opened, String>>>)>,
    chunks: HashMap<ChunkId, Chunk>,
    tiles: HashMap<(usize, TileKey), ChunkId>,
    /// Tiles that play built, with what they take: no file has a say in them.
    rebuilt: HashMap<(usize, TileKey), u64>,
    /// Tiles that came, or turned out to be damaged, for the builder.
    arrived: Vec<(usize, TileKey)>,
    send: Sender<Unpacked>,
    results: Mutex<Receiver<Unpacked>>,
    reading: usize,
    sources: HashSet<SourceKey>,
    squares: HashMap<(i64, i64, u64), SourceKey>,
    last_square: u64,
    looked: Option<Instant>,
    /// Somebody wants to look further: the sources are out of date.
    stale: AtomicBool,
    /// Nothing was to be done in the last step.
    idle: bool,
    /// The limit is reached.
    full: bool,
    /// What the files hold, packed.
    packed: u64,
    step: u64,
    /// Whether what was wanted when the files were opened is there.
    pub(crate) started: bool,
}

impl Saved {
    fn new(kinds: Vec<For>, range: f64, limit: u64) -> Self {
        let (send, results) = channel();
        let mut grid = StreamGrid::new();
        let side = kinds
            .iter()
            .map(|kind| kind.grid().tile_size())
            .fold(f64::INFINITY, f64::min);
        grid.set_channel(TILES, config(side, range, limit));
        Self {
            grid,
            range,
            limit,
            small: SMALL.min(limit),
            kinds,
            opening: Vec::new(),
            chunks: HashMap::new(),
            tiles: HashMap::new(),
            rebuilt: HashMap::new(),
            arrived: Vec::new(),
            send,
            results: Mutex::new(results),
            reading: 0,
            sources: HashSet::new(),
            squares: HashMap::new(),
            last_square: 0,
            looked: None,
            stale: AtomicBool::new(false),
            idle: false,
            full: false,
            packed: 0,
            step: 0,
            started: false,
        }
    }

    /// Read the header and table of `path` off the frame.
    fn open(&mut self, owner: Entity, path: PathBuf) {
        let (send, from) = channel();
        editor_task_queue::pools::spawn_background(move || {
            let _ = send.send(open(path));
        });
        self.opening.push((owner, Mutex::new(from)));
        self.started = false;
    }

    /// The stamp of a saved tile.
    fn stamp(&self, body: usize, key: TileKey) -> Option<u64> {
        let id = self.tiles.get(&(body, key))?;
        Some(self.chunks.get(id)?.stamp)
    }

    /// Play built this tile: it is kept as it is, and no file replaces it.
    pub(crate) fn rebuild(&mut self, body: usize, key: TileKey, bytes: u64) {
        self.rebuilt.insert((body, key), bytes);
        if let Some(id) = self.tiles.remove(&(body, key)) {
            if let Some(chunk) = self.chunks.remove(&id) {
                self.packed -= chunk.at.end - chunk.at.start;
            }
            self.grid.remove_chunks(&[id]);
        }
    }

    /// The tile at `key` left with its level part: a file may bring it again.
    pub(crate) fn unkeep(&mut self, body: usize, key: TileKey) {
        self.rebuilt.remove(&(body, key));
    }

    /// The level part that `owner`'s file is of left.
    fn forget(&mut self, owner: Entity) {
        self.opening.retain(|(of, _)| *of != owner);
        let gone: Vec<ChunkId> = (self.chunks.iter())
            .filter(|(_, chunk)| chunk.owner == owner)
            .map(|(&id, _)| id)
            .collect();
        for id in &gone {
            if let Some(chunk) = self.chunks.remove(id) {
                self.tiles.remove(&(chunk.body, chunk.key));
                self.packed -= chunk.at.end - chunk.at.start;
            }
        }
        self.grid.remove_chunks(&gone);
    }

    fn set_source(
        &mut self,
        key: SourceKey,
        at: [f64; 3],
        velocity: [f64; 3],
        scale: f64,
        priority: i8,
    ) {
        let source = Source {
            frame: LEVEL,
            position: [at[0], 0.0, at[2]],
            velocity: [velocity[0], 0.0, velocity[2]],
            range_scale: scale as f32,
            priority,
            channels: 1 << TILES.0,
        };
        self.grid.set_source(key, Some(source));
    }

    /// Say where tiles are wanted now.
    fn look(&mut self, world: &World, planets: &Planets) {
        let mut keys = HashSet::new();
        for (number, source) in streaming_sources(world).iter().enumerate() {
            let key = SourceKey(
                source
                    .id
                    .map_or(number as u64, |id| 1 << 62 | id.to_bits() as u64),
            );
            keys.insert(key);
            let scale = f64::from(source.range_scale).clamp(0.1, 4.0);
            self.set_source(
                key,
                source.position,
                source.velocity,
                scale,
                source.priority,
            );
        }
        let due = self.stale.load(Ordering::Relaxed)
            || self.looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN);
        if due {
            self.looked = Some(Instant::now());
            let wanted = self.wanted(world, planets);
            self.squares.retain(|square, _| wanted.contains_key(square));
            for (square, (priority, everywhere)) in wanted {
                let (x, z, reach) = square;
                let key = match self.squares.get(&square) {
                    Some(&key) => key,
                    None => {
                        self.last_square += 1;
                        let key = SourceKey(1 << 63 | self.last_square);
                        self.squares.insert(square, key);
                        key
                    }
                };
                let at = [x as f64 * SQUARE, 0.0, z as f64 * SQUARE];
                // To the corners of the square from its middle.
                let mut reach = reach as f64 + SQUARE * std::f64::consts::FRAC_1_SQRT_2;
                if everywhere {
                    reach = 1.0e9;
                }
                self.set_source(key, at, [0.0; 3], reach / self.range, priority);
            }
            self.stale.store(false, Ordering::Relaxed);
        }
        keys.extend(self.squares.values());
        for gone in self.sources.difference(&keys) {
            self.grid.set_source(*gone, None);
        }
        self.sources = keys;
    }

    /// The squares around NPCs and along their ways, each with how far around
    /// it tiles are wanted, and whether that is everywhere.
    fn wanted(&self, world: &World, planets: &Planets) -> HashMap<(i64, i64, u64), (i8, bool)> {
        let mut wanted = HashMap::new();
        let mut want = |at: DVec3, reach: f64, priority: i8, everywhere: bool| {
            let square = (at / SQUARE).round();
            let key = (square.x as i64, square.z as i64, reach.ceil() as u64);
            wanted.entry(key).or_insert((priority, everywhere));
        };
        let place = |object: Entity| {
            let at = world_matrix_of(world, object)?.w_axis.truncate();
            (at.is_finite() && planets.number_at(at).is_none()).then_some(at)
        };
        let unpacked = self.packed.saturating_mul(UNPACKS_TO);
        if unpacked <= self.small {
            want(DVec3::ZERO, 0.0, -2, true);
        }
        // Those that are yet to be made need ground to be put on.
        for (_, object, spawner) in attachments::enabled_components::<SpawnerComponent>(world) {
            if let Some(at) = place(object) {
                want(
                    at,
                    AROUND_NPC + f64::from(spawner.radius.max(0.0)),
                    0,
                    false,
                );
            }
        }
        for (instance, npc, _) in attachments::enabled_components::<NavAgentComponent>(world) {
            let Some(at) = place(npc) else { continue };
            want(at, AROUND_NPC, 0, false);
            let Some((goal, wide)) = agent::way_of(world, instance, &Ground::level()) else {
                continue;
            };
            // All of a level that does not fit would push out what is near.
            let fits = unpacked <= self.limit;
            if wide >= EVERYWHERE && fits {
                want(at, AROUND_NPC + 1.0, -1, true);
            }
            let beside = BESIDE_WAY[usize::from(wide).min(BESIDE_WAY.len() - 1)];
            let steps = (at.distance(goal) / SQUARE).ceil().min(4096.0) as u32;
            for step in 1..=steps {
                let along = at.lerp(goal, f64::from(step) / f64::from(steps));
                want(along, beside, -1, false);
            }
        }
        wanted
    }
}

fn config(side: f64, range: f64, memory: u64) -> ChannelConfig {
    ChannelConfig {
        cell_size: side,
        range,
        leave_at: 1.15,
        min_stay: Duration::ZERO,
        memory,
    }
}

fn open(path: PathBuf) -> Result<Opened, String> {
    let fail = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    let (bodies, bytes) = if engine_fs::virtual_fs::open_read_streams(&path) {
        let from = engine_fs::virtual_fs::open_read(&path).map_err(|error| fail(&error))?;
        let bodies = file::table(&mut BufReader::new(from)).map_err(|error| fail(&error))?;
        (bodies, Bytes::At(path.clone()))
    } else {
        let bytes = engine_fs::virtual_fs::read_file(&path).map_err(|error| fail(&error))?;
        let bodies = file::table(&mut &bytes[..]).map_err(|error| fail(&error))?;
        (bodies, Bytes::Kept(bytes))
    };
    Ok(Opened {
        bytes: Arc::new(bytes),
        bodies,
    })
}

/// The tile at `at` of a file.
fn read_tile(from: &Bytes, at: &Range<u64>) -> Result<Option<Tile>, String> {
    let length = at.end - at.start;
    let damaged = || file::FileError::Damaged.to_string();
    if length > file::LARGEST_PACKED {
        return Err(damaged());
    }
    let tile = match from {
        Bytes::Kept(bytes) => file::tile(
            bytes
                .get(at.start as usize..at.end as usize)
                .ok_or_else(damaged)?,
        ),
        Bytes::At(path) => {
            let read = || -> std::io::Result<Vec<u8>> {
                let mut from = engine_fs::virtual_fs::open_read(path)
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                from.seek(SeekFrom::Start(at.start))?;
                let mut packed = vec![0; length as usize];
                from.read_exact(&mut packed)?;
                Ok(packed)
            };
            file::tile(&read().map_err(|error| error.to_string())?)
        }
    };
    tile.map_err(|error| error.to_string())
}

impl Navigation {
    /// Open a level's file, to load its tiles by distance.
    pub(crate) fn stream_file(&mut self, owner: Entity, path: PathBuf) {
        let kinds: Vec<For> = (self.bodies.iter())
            .filter(|body| body.planet().is_none())
            .map(|body| body.kind())
            .collect();
        if kinds.is_empty() {
            return;
        }
        self.saved
            .get_or_insert_with(|| {
                Box::new(Saved::new(kinds, crate::budget::navmesh_range(), LIMIT))
            })
            .open(owner, path);
    }

    /// The bodies are other ones now: what was read for them goes.
    pub(crate) fn stop_streaming(&mut self) {
        let Some(saved) = self.saved.take() else {
            return;
        };
        for chunk in saved.chunks.values() {
            let kind = &saved.kinds[chunk.body];
            if let Some(body) = self.bodies.iter().position(|body| body.kind() == *kind) {
                self.take_tile(body, chunk.key);
            }
        }
    }

    pub(crate) fn forget_file(&mut self, owner: Entity) {
        if let Some(saved) = &mut self.saved {
            saved.forget(owner);
        }
    }

    /// One frame of loading and dropping.
    pub(crate) fn stream(&mut self, world: &World) {
        let Some(mut saved) = self.saved.take() else {
            return;
        };
        profiling::profile_scope!("NPCs::StreamTiles");
        self.take_tables(&mut saved);
        // Until a table is there, nothing is known to be wanted.
        let is_open = saved.opening.is_empty();
        while let Ok(Unpacked { id, tile }) = saved.results.get_mut().try_recv() {
            saved.reading -= 1;
            let bytes = match tile {
                Ok(tile) => {
                    let bytes = tile.as_ref().map_or(0, Tile::bytes) as u64;
                    if let Some(chunk) = saved.chunks.get_mut(&id) {
                        chunk.held = Some(Built {
                            stamp: chunk.stamp,
                            tile: tile.map(Arc::new),
                        });
                    }
                    Outcome::Done { bytes }
                }
                Err(error) => {
                    if let Some(chunk) = saved.chunks.remove(&id) {
                        saved.packed -= chunk.at.end - chunk.at.start;
                        tracing::error!(
                            "the navmesh tile {}, {} is left out: {error}",
                            chunk.key.x,
                            chunk.key.z
                        );
                        saved.tiles.remove(&(chunk.body, chunk.key));
                        saved.arrived.push((chunk.body, chunk.key));
                    }
                    Outcome::Failed
                }
            };
            saved.grid.report(Order::Prepare(id), bytes, Duration::ZERO);
        }
        let looked = saved.looked;
        saved.look(world, &self.planets);
        let looked = saved.looked != looked;
        let side = saved.kinds.iter().map(|kind| kind.grid().tile_size());
        let side = side.fold(f64::INFINITY, f64::min);
        // What play built stays, and takes from the same memory, in steps.
        let step = (saved.limit / 64).max(1);
        let rebuilt = saved.rebuilt.values().sum::<u64>().div_ceil(step) * step;
        let memory = saved.limit.saturating_sub(rebuilt).max(saved.limit / 4);
        saved
            .grid
            .set_channel(TILES, config(side, saved.range, memory));
        saved.step += 1;
        let now = Duration::from_millis(saved.step);
        let (mut wanted, mut placed, mut done) = (Vec::new(), 0, true);
        while placed < PLACED_PER_FRAME {
            let Some(order) = saved.grid.next(now) else {
                break;
            };
            done = false;
            let outcome = match order {
                Order::Prepare(id) => match saved.chunks.get(&id) {
                    Some(chunk) => {
                        wanted.push((id, chunk.from.clone(), chunk.at.clone()));
                        continue;
                    }
                    None => Outcome::Failed,
                },
                Order::Activate(id) => {
                    let mut bytes = 0;
                    if let Some(chunk) = saved.chunks.get(&id)
                        && let Some(built) = &chunk.held
                    {
                        bytes = built.tile.as_ref().map_or(0, |tile| tile.bytes()) as u64;
                        placed += 1;
                        if !self.bodies[chunk.body].built.contains_key(&chunk.key) {
                            self.put_tile(chunk.body, chunk.key, built.clone());
                            saved.arrived.push((chunk.body, chunk.key));
                        }
                    }
                    Outcome::Done { bytes }
                }
                Order::Deactivate(id) => {
                    let mut bytes = 0;
                    if let Some(chunk) = saved.chunks.get(&id) {
                        bytes = (chunk.held.as_ref())
                            .and_then(|built| built.tile.as_ref())
                            .map_or(0, |tile| tile.bytes()) as u64;
                        self.take_tile(chunk.body, chunk.key);
                    }
                    Outcome::Done { bytes }
                }
                Order::Release(id) => {
                    if let Some(chunk) = saved.chunks.get_mut(&id) {
                        chunk.held = None;
                    }
                    Outcome::Done { bytes: 0 }
                }
            };
            saved.grid.report(order, outcome, Duration::ZERO);
        }
        saved.reading += wanted.len();
        if !wanted.is_empty() {
            let send = saved.send.clone();
            editor_task_queue::pools::spawn_background(move || {
                // In the order given: the nearest first.
                for (id, from, at) in wanted {
                    let tile = read_tile(&from, &at);
                    if send.send(Unpacked { id, tile }).is_err() {
                        break;
                    }
                }
            });
        }
        saved.idle = is_open && done && saved.reading == 0;
        saved.started |= saved.idle;
        // With nothing under way, a tile that is wanted and not there was left out.
        if saved.idle && looked {
            let used = saved.grid.memory(TILES);
            let full = used > memory / 2 && !self.has_all_wanted(&saved, world);
            if full && !saved.full {
                tracing::warn!(
                    "the navmesh's tiles take {used} bytes, and {} are the limit: the furthest \
                     are left out",
                    saved.limit
                );
            }
            saved.full = full;
        }
        self.saved = Some(saved);
    }

    /// Take the tables that were read.
    fn take_tables(&mut self, saved: &mut Saved) {
        let mut opened = Vec::new();
        saved.opening.retain_mut(|(owner, from)| {
            match from.get_mut().try_recv() {
                Ok(result) => opened.push((*owner, result)),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {}
            }
            false
        });
        for (owner, result) in opened {
            let Opened { bytes, bodies } = match result {
                Ok(opened) => opened,
                Err(error) => {
                    tracing::warn!("{error}");
                    continue;
                }
            };
            let mut chunks = Vec::new();
            for listed in bodies {
                // Built for a body that has changed since: not its tiles.
                let of = |kind: &For| {
                    (&kind.name, kind.body, kind.detail)
                        == (&listed.name, listed.body, listed.detail)
                };
                let Some(body) = saved.kinds.iter().position(of) else {
                    continue;
                };
                if !listed.tiles.is_empty() {
                    self.bare.remove(&owner);
                }
                let grid = saved.kinds[body].grid();
                let side = saved
                    .kinds
                    .iter()
                    .map(|kind| kind.grid().tile_size())
                    .fold(f64::INFINITY, f64::min);
                for entry in listed.tiles {
                    let tile = (body, entry.key);
                    if saved.tiles.contains_key(&tile)
                        || self.bodies[body].built.contains_key(&entry.key)
                        || saved.rebuilt.contains_key(&tile)
                    {
                        continue;
                    }
                    // Where nobody walks there is nothing to load later.
                    if entry.at.is_empty() {
                        let built = Built {
                            stamp: entry.stamp,
                            tile: None,
                        };
                        self.put_tile(body, entry.key, built);
                        continue;
                    }
                    let low = entry.key.origin(&grid);
                    let size = grid.tile_size();
                    let id = ChunkId {
                        frame: LEVEL,
                        channel: TILES,
                        tag: Tag(body as u32),
                        size: 0,
                        // A tile is as large as a cell or larger: no two share one.
                        place: [low.x, 0.0, low.z].map(|at| (at / side + 0.5).floor() as i64),
                    };
                    chunks.push(stream::Chunk {
                        id,
                        bounds: stream::Box3 {
                            min: [low.x, 0.0, low.z],
                            max: [low.x + size, 0.0, low.z + size],
                        },
                        solid: None,
                        baseline: entry.stamp,
                    });
                    saved.packed += entry.at.end - entry.at.start;
                    saved.tiles.insert(tile, id);
                    saved.chunks.insert(
                        id,
                        Chunk {
                            owner,
                            body,
                            key: entry.key,
                            stamp: entry.stamp,
                            from: bytes.clone(),
                            at: entry.at,
                            held: None,
                        },
                    );
                }
            }
            saved.grid.add_chunks(&chunks);
            saved.looked = None;
        }
    }

    /// The stamp of the tile at `key`: of the one there, or of the saved one
    /// that is not loaded. And whether it is the latter.
    pub(crate) fn stamp_of(&self, body: usize, key: TileKey) -> Option<(u64, bool)> {
        let built = self.bodies.get(body)?.built.get(&key);
        match built {
            Some(built) => Some((built.stamp, false)),
            None => Some((self.saved.as_ref()?.stamp(body, key)?, true)),
        }
    }

    /// The saved tiles that came since the last call.
    pub(crate) fn take_arrived(&mut self) -> Vec<(usize, TileKey)> {
        let saved = self.saved.as_mut();
        saved.map_or_else(Vec::new, |saved| std::mem::take(&mut saved.arrived))
    }

    /// Whether the saved tile under a place in space is still to come.
    pub(crate) fn is_out(&self, body: usize, at: DVec3) -> bool {
        let (Some(saved), Some(on)) = (&self.saved, self.bodies.get(body)) else {
            return false;
        };
        let grid = on.mesh.grid();
        let key = TileKey::at(grid, grid.to_map(at));
        let is_out = !on.built.contains_key(&key) && saved.tiles.contains_key(&(body, key));
        is_out && !(saved.full && saved.idle)
    }

    /// A way of `body` ended short: whether tiles that are out may lead further.
    /// If so, NPCs have more of them from now on, as `wide` counts.
    pub(crate) fn look_further(&self, body: usize, wide: &mut u8) -> bool {
        let Some(saved) = &self.saved else {
            return false;
        };
        let Some(on) = self.bodies.get(body) else {
            return false;
        };
        let is_out = |&(of, key): &(usize, TileKey)| of == body && !on.built.contains_key(&key);
        if saved.full || !saved.tiles.keys().any(is_out) {
            return false;
        }
        // What was asked for is still on its way.
        if saved.stale.load(Ordering::Relaxed) || !saved.idle {
            return true;
        }
        if *wide >= EVERYWHERE {
            return false;
        }
        *wide += 1;
        saved.stale.store(true, Ordering::Relaxed);
        true
    }

    /// Whether every saved tile around `source` is loaded, as far as the limit
    /// allows.
    pub(crate) fn has_tiles_around(&self, source: &StreamingSource) -> bool {
        let Some(saved) = &self.saved else {
            return true;
        };
        if !saved.opening.is_empty() {
            return false;
        }
        if saved.full && saved.idle {
            return true;
        }
        let range = saved.range * f64::from(source.range_scale).clamp(0.1, 4.0);
        let [x, _, z] = source.position;
        self.has_all_within(saved, x, z, range)
    }

    /// Whether what every source and square wants is loaded.
    fn has_all_wanted(&self, saved: &Saved, world: &World) -> bool {
        let sources = streaming_sources(world);
        let around_sources = sources.iter().all(|source| {
            let range = saved.range * f64::from(source.range_scale).clamp(0.1, 4.0);
            let [x, _, z] = source.position;
            self.has_all_within(saved, x, z, range)
        });
        around_sources
            && saved.squares.keys().all(|&(x, z, reach)| {
                let [x, z] = [x, z].map(|at| at as f64 * SQUARE);
                self.has_all_within(saved, x, z, reach as f64)
            })
    }

    /// Whether every saved tile within `range` of a place, seen from above, is
    /// loaded.
    fn has_all_within(&self, saved: &Saved, x: f64, z: f64, range: f64) -> bool {
        let within = stream::Box3 {
            min: [x - range, 0.0, z - range],
            max: [x + range, 0.0, z + range],
        };
        let mut all = true;
        saved.grid.visit(LEVEL, TILES, within, &mut |id, _| {
            let Some(chunk) = saved.chunks.get(&id) else {
                return;
            };
            let grid = saved.kinds[chunk.body].grid();
            let low = chunk.key.origin(&grid);
            let past = |at: f64, low: f64| (low - at).max(at - low - grid.tile_size()).max(0.0);
            let near = past(x, low.x).hypot(past(z, low.z)) < range;
            all &= !near || self.bodies[chunk.body].built.contains_key(&chunk.key);
        });
        all
    }

    /// Bytes of the loaded navmesh: the tiles as they were built, and the
    /// meshes joined from them.
    pub fn bytes(&self) -> usize {
        let meshes = self.bodies.iter().map(|body| body.mesh.bytes());
        meshes.sum()
    }
}

/// Whether the navmesh around `source` is loaded (`AreaReadyRegistration`).
pub fn is_ready(world: &World, source: &StreamingSource) -> bool {
    let navigation = crate::navigation::of(world);
    navigation.is_none_or(|navigation| navigation.read().has_tiles_around(source))
}

#[cfg(test)]
mod tests;
