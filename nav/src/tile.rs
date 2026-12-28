//! One tile: walkable convex polygons, and the ground's shape inside them.

use glam::{DVec3, Vec3};

use crate::body::Grid;

/// Which tile, counted from the world's origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    pub x: i32,
    pub z: i32,
}

impl TileKey {
    pub fn at(grid: &Grid, point: DVec3) -> Self {
        let size = grid.tile_size();
        Self {
            x: (point.x / size).floor() as i32,
            z: (point.z / size).floor() as i32,
        }
    }

    /// The world position of the tile's corner, at height 0.
    pub fn origin(self, grid: &Grid) -> DVec3 {
        let size = grid.tile_size();
        DVec3::new(f64::from(self.x) * size, 0.0, f64::from(self.z) * size)
    }

    pub fn beside(self, side: usize) -> Self {
        match side {
            0 => Self {
                x: self.x - 1,
                ..self
            },
            1 => Self {
                x: self.x + 1,
                ..self
            },
            2 => Self {
                z: self.z - 1,
                ..self
            },
            _ => Self {
                z: self.z + 1,
                ..self
            },
        }
    }
}

/// Ordinary ground. Other kinds are numbered from 1 by whoever builds.
pub const PLAIN_GROUND: u8 = 0;
/// The kind of ground that is the surface of water, for those who swim
/// ([`crate::water`]). A project's own are the numbers between.
pub const SWUM: u8 = 254;

/// No polygon on the other side of an edge.
pub const NO_POLYGON: u16 = u16::MAX;

/// A convex polygon: corners `first..first + count` of [`Tile::corners`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Polygon {
    pub first: u32,
    pub count: u8,
    pub ground: u8,
    /// Its triangles in [`Tile::triangles`].
    pub first_triangle: u32,
    pub triangles: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    /// The height cell 0 stands for, counted in the grid's rises. Whole, so
    /// neighbours agree on heights exactly.
    pub base: i32,
    /// In cells from the tile's corner; `y` in rises from `base`.
    pub vertices: Vec<[u16; 3]>,
    pub polygons: Vec<Polygon>,
    /// Vertex of each polygon corner, going round.
    pub corners: Vec<u16>,
    /// The polygon across the edge from each corner to the next.
    pub neighbours: Vec<u16>,
    /// The ground's shape: metres from the tile's corner, `y` from `base`.
    pub surface: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

impl Tile {
    pub fn corners_of(&self, polygon: &Polygon) -> &[u16] {
        &self.corners[polygon.first as usize..][..usize::from(polygon.count)]
    }

    pub fn neighbours_of(&self, polygon: &Polygon) -> &[u16] {
        &self.neighbours[polygon.first as usize..][..usize::from(polygon.count)]
    }

    pub fn triangles_of(&self, polygon: &Polygon) -> &[[u32; 3]] {
        &self.triangles[polygon.first_triangle as usize..][..polygon.triangles as usize]
    }

    /// A vertex in metres from the tile's corner, `y` from `base`.
    pub fn local(&self, grid: &Grid, vertex: u16) -> Vec3 {
        let [x, y, z] = self.vertices[usize::from(vertex)];
        Vec3::new(
            f32::from(x) * grid.cell,
            f32::from(y) * grid.rise,
            f32::from(z) * grid.cell,
        )
    }

    /// What [`Self::local`] is measured from, in the world.
    pub fn origin(&self, grid: &Grid, key: TileKey) -> DVec3 {
        key.origin(grid) + DVec3::Y * f64::from(self.base) * f64::from(grid.rise)
    }

    /// The memory it holds, behind the `Arc` it is shared by.
    pub(crate) fn bytes(&self) -> usize {
        // The `Arc` counts who holds it, twice.
        2 * size_of::<usize>()
            + size_of::<Self>()
            + room(&self.vertices)
            + room(&self.polygons)
            + room(&self.corners)
            + room(&self.neighbours)
            + room(&self.surface)
            + room(&self.triangles)
    }

    /// Whether every index points at something: a file may say anything.
    pub fn is_sound(&self) -> bool {
        let range = |first: u32, count: usize, len: usize| {
            (first as usize)
                .checked_add(count)
                .is_some_and(|end| end <= len)
        };
        self.corners.len() == self.neighbours.len()
            && self.polygons.len() < usize::from(NO_POLYGON)
            && self.polygons.iter().all(|p| {
                p.count >= 3
                    && range(p.first, usize::from(p.count), self.corners.len())
                    && range(p.first_triangle, p.triangles as usize, self.triangles.len())
            })
            && self
                .corners
                .iter()
                .all(|&c| usize::from(c) < self.vertices.len())
            && self
                .neighbours
                .iter()
                .all(|&n| n == NO_POLYGON || usize::from(n) < self.polygons.len())
            && self
                .triangles
                .iter()
                .flatten()
                .all(|&v| (v as usize) < self.surface.len())
            && self.surface.iter().flatten().all(|v| v.is_finite())
    }
}

/// The bytes a list has room for.
pub(crate) fn room<T>(list: &Vec<T>) -> usize {
    list.capacity() * size_of::<T>()
}
