//! The `.navmesh`: a level's built tiles. Derived, so a file that cannot be
//! read is built again, never repaired.
//!
//! ```text
//! PNAV  version  body count
//! per body:  name, body, detail, tile count, per tile: key, stamp, offset, length
//! tiles, each compressed on its own (length 0: nobody can walk there)
//! ```
//!
//! A tile's stamp is a hash of what it was built from, so opening a level
//! builds only what changed. Numbers are little-endian.

use std::io::Read;
use std::ops::Range;

use crate::body::Body;
use crate::tile::{Polygon, Tile, TileKey};

const MAGIC: &[u8; 4] = b"PNAV";
pub const VERSION: u32 = 1;
pub const EXTENSION: &str = "navmesh";

/// No tile is larger unpacked; a file that says so is damaged.
const LARGEST_TILE: usize = 64 << 20;
/// Nor packed: lz4 adds less than one part in two hundred.
pub const LARGEST_PACKED: u64 = 65 << 20;
/// A body's name is no longer.
const LONGEST_NAME: u32 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("not a navmesh")]
    NotANavmesh,
    #[error("built by another version of the engine")]
    OtherVersion,
    #[error("the navmesh is damaged")]
    Damaged,
}

/// What a file holds for one body.
#[derive(Clone, Debug, PartialEq)]
pub struct Built {
    pub name: String,
    pub body: Body,
    pub detail: f32,
    pub tiles: Vec<BuiltTile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuiltTile {
    pub key: TileKey,
    pub stamp: u64,
    pub tile: Option<Tile>,
}

/// Where a tile is in its file, and what it was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: TileKey,
    pub stamp: u64,
    /// Its bytes in the file; none when nobody can walk there.
    pub at: Range<u64>,
}

/// What a file says of one body before its tiles.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub name: String,
    pub body: Body,
    pub detail: f32,
    pub tiles: Vec<Entry>,
}

/// An opened file: its tiles are unpacked when asked for.
pub struct Reader<'a> {
    bytes: &'a [u8],
    bodies: Vec<Listed>,
}

/// Read a file's header and table, which are at its start: the tiles can then
/// be read one at a time ([`tile`]). Whether they are all in the file is told
/// when they are read.
pub fn table(from: &mut impl Read) -> Result<Vec<Listed>, FileError> {
    let mut take = Stream { from, read: 0 };
    if take.array() != Some(*MAGIC) {
        return Err(FileError::NotANavmesh);
    }
    if take.u32() != Some(VERSION) {
        return Err(FileError::OtherVersion);
    }
    let mut read = || -> Option<_> {
        let mut bodies = Vec::new();
        // Each number is read before room is made for what it counts.
        for _ in 0..take.u32()? {
            let length = take.u32().filter(|&length| length <= LONGEST_NAME)?;
            let mut name = vec![0; length as usize];
            take.fill(&mut name)?;
            let name = String::from_utf8(name).ok()?;
            let body = Body {
                radius: take.f32()?,
                height: take.f32()?,
                step: take.f32()?,
                slope: take.f32()?,
            };
            let detail = take.f32()?;
            let mut tiles = Vec::new();
            for _ in 0..take.u32()? {
                let key = TileKey {
                    x: take.u32()? as i32,
                    z: take.u32()? as i32,
                };
                let stamp = take.u64()?;
                let (start, length) = (take.u64()?, take.u64()?);
                let at = start..start.checked_add(length)?;
                tiles.push(Entry { key, stamp, at });
            }
            bodies.push(Listed {
                name,
                body,
                detail,
                tiles,
            });
        }
        Some(bodies)
    };
    let mut bodies = read().ok_or(FileError::Damaged)?;
    // The table counts from where the tiles begin.
    let head = take.read;
    for entry in bodies.iter_mut().flat_map(|body| &mut body.tiles) {
        let at = |place: u64| place.checked_add(head).ok_or(FileError::Damaged);
        entry.at = at(entry.at.start)?..at(entry.at.end)?;
    }
    Ok(bodies)
}

/// Unpack a tile from its bytes of the file; `None` when nobody can walk there.
pub fn tile(packed: &[u8]) -> Result<Option<Tile>, FileError> {
    if packed.is_empty() {
        return Ok(None);
    }
    // The size is the file's word: check it before making room for it.
    if Take(packed)
        .u32()
        .is_none_or(|size| size as usize > LARGEST_TILE)
    {
        return Err(FileError::Damaged);
    }
    let plain = lz4_flex::decompress_size_prepended(packed).map_err(|_| FileError::Damaged)?;
    unpack(&plain)
        .filter(Tile::is_sound)
        .map(Some)
        .ok_or(FileError::Damaged)
}

pub fn write(bodies: &[Built]) -> Vec<u8> {
    let mut head = MAGIC.to_vec();
    head.extend(VERSION.to_le_bytes());
    head.extend((bodies.len() as u32).to_le_bytes());
    let mut packed = Vec::new();
    for built in bodies {
        head.extend((built.name.len() as u32).to_le_bytes());
        head.extend(built.name.as_bytes());
        for value in [
            built.body.radius,
            built.body.height,
            built.body.step,
            built.body.slope,
            built.detail,
        ] {
            head.extend(value.to_le_bytes());
        }
        head.extend((built.tiles.len() as u32).to_le_bytes());
        for tile in &built.tiles {
            let start = packed.len() as u64;
            if let Some(tile) = &tile.tile {
                packed.extend(lz4_flex::compress_prepend_size(&pack(tile)));
            }
            head.extend(tile.key.x.to_le_bytes());
            head.extend(tile.key.z.to_le_bytes());
            head.extend(tile.stamp.to_le_bytes());
            head.extend(start.to_le_bytes());
            head.extend((packed.len() as u64 - start).to_le_bytes());
        }
    }
    head.extend(packed);
    head
}

impl<'a> Reader<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, FileError> {
        let bodies = table(&mut &bytes[..])?;
        let mut entries = bodies.iter().flat_map(|body| &body.tiles);
        if entries.any(|entry| entry.at.end > bytes.len() as u64) {
            return Err(FileError::Damaged);
        }
        Ok(Self { bytes, bodies })
    }

    pub fn bodies(&self) -> impl Iterator<Item = (&str, Body, f32)> {
        self.bodies
            .iter()
            .map(|body| (body.name.as_str(), body.body, body.detail))
    }

    /// The tiles of the `body`th body, with their stamps.
    pub fn tiles(&self, body: usize) -> impl Iterator<Item = (TileKey, u64)> + '_ {
        self.bodies
            .get(body)
            .into_iter()
            .flat_map(|body| &body.tiles)
            .map(|entry| (entry.key, entry.stamp))
    }

    /// Unpack a body's `index`th tile; `None` when nobody can walk there.
    pub fn tile(&self, body: usize, index: usize) -> Result<Option<Tile>, FileError> {
        let entry = self
            .bodies
            .get(body)
            .and_then(|body| body.tiles.get(index))
            .ok_or(FileError::Damaged)?;
        tile(&self.bytes[entry.at.start as usize..entry.at.end as usize])
    }
}

fn pack(tile: &Tile) -> Vec<u8> {
    let mut out = tile.base.to_le_bytes().to_vec();
    for count in [
        tile.vertices.len(),
        tile.polygons.len(),
        tile.corners.len(),
        tile.surface.len(),
        tile.triangles.len(),
    ] {
        out.extend((count as u32).to_le_bytes());
    }
    out.extend(tile.vertices.iter().flatten().flat_map(|v| v.to_le_bytes()));
    for polygon in &tile.polygons {
        out.extend(polygon.first.to_le_bytes());
        out.extend(polygon.first_triangle.to_le_bytes());
        out.extend(polygon.triangles.to_le_bytes());
        out.extend([polygon.count, polygon.ground]);
    }
    out.extend(
        tile.corners
            .iter()
            .chain(&tile.neighbours)
            .flat_map(|v| v.to_le_bytes()),
    );
    out.extend(tile.surface.iter().flatten().flat_map(|v| v.to_le_bytes()));
    out.extend(
        tile.triangles
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes()),
    );
    out
}

fn unpack(bytes: &[u8]) -> Option<Tile> {
    let mut take = Take(bytes);
    let base = take.u32()? as i32;
    let mut counts = [0usize; 5];
    for count in &mut counts {
        *count = take.u32()? as usize;
    }
    let [vertices, polygons, corners, surface, triangles] = counts;
    // Collecting stops at the first number that is missing, so a wrong count costs no memory.
    let tile = Tile {
        base,
        vertices: (0..vertices)
            .map(|_| Some([take.u16()?, take.u16()?, take.u16()?]))
            .collect::<Option<_>>()?,
        polygons: (0..polygons)
            .map(|_| {
                let (first, first_triangle, triangles) = (take.u32()?, take.u32()?, take.u32()?);
                let &[count, ground] = take.bytes(2)? else {
                    return None;
                };
                Some(Polygon {
                    first,
                    count,
                    ground,
                    first_triangle,
                    triangles,
                })
            })
            .collect::<Option<_>>()?,
        corners: (0..corners).map(|_| take.u16()).collect::<Option<_>>()?,
        neighbours: (0..corners).map(|_| take.u16()).collect::<Option<_>>()?,
        surface: (0..surface)
            .map(|_| Some([take.f32()?, take.f32()?, take.f32()?]))
            .collect::<Option<_>>()?,
        triangles: (0..triangles)
            .map(|_| Some([take.u32()?, take.u32()?, take.u32()?]))
            .collect::<Option<_>>()?,
    };
    take.0.is_empty().then_some(tile)
}

struct Take<'a>(&'a [u8]);

impl<'a> Take<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        self.array().map(f32::from_le_bytes)
    }
}

/// Numbers from a stream, and how much of it they took.
struct Stream<'a, R> {
    from: &'a mut R,
    read: u64,
}

impl<R: Read> Stream<'_, R> {
    fn fill(&mut self, into: &mut [u8]) -> Option<()> {
        self.from.read_exact(into).ok()?;
        self.read += into.len() as u64;
        Some(())
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.fill(&mut bytes)?;
        Some(bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        self.array().map(f32::from_le_bytes)
    }
}
