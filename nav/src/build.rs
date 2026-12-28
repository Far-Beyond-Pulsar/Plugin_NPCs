//! Solid triangles into a tile. The only file that knows the tile builder
//! (`rerecast`, a Rust port of Recast).
//!
//! A tile is built from what lies in it and a margin around it, so it comes
//! out the same whether its neighbours are built or not.

use glam::{DVec3, UVec3, Vec2, Vec3, Vec3A};
use rerecast::{
    Aabb3d, AreaType, BuildContoursFlags, CompactHeightfield, ConvexVolume, DetailNavmesh,
    HeightfieldBuilder, TriMesh,
};

use crate::body::{Body, Grid, TILE_CELLS};
use crate::columns::Columns;
use crate::tile::{NO_POLYGON, PLAIN_GROUND, Polygon, SWUM, Tile, TileKey};
use crate::water::Water;

/// Something solid: triangles around `origin`, in space ([`crate::ball`]),
/// seen from outside counter-clockwise.
#[derive(Clone, Debug, Default)]
pub struct Solid {
    pub origin: DVec3,
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// It is convex and solid all through: nobody stands inside it. Without
    /// this it is a skin, and a floor inside a closed one is walkable, as a
    /// room is.
    pub filled: bool,
}

impl Solid {
    /// The box in the world around it; `None` when it has no vertices.
    pub fn bounds(&self) -> Option<(DVec3, DVec3)> {
        let first = *self.vertices.first()?;
        let (low, high) = self
            .vertices
            .iter()
            .fold((first, first), |(low, high), v| (low.min(*v), high.max(*v)));
        Some((self.origin + low.as_dvec3(), self.origin + high.as_dvec3()))
    }

    /// How far along the ray it is, in lengths of `direction`.
    pub fn hit(&self, from: DVec3, direction: DVec3) -> Option<f64> {
        let corner = |index: u32| self.vertices[index as usize].as_dvec3();
        let triangles = self.triangles.iter().map(|triangle| triangle.map(corner));
        first_hit(triangles, from - self.origin, direction)
    }
}

/// How far along the ray the first of `triangles` is, in lengths of
/// `direction`.
pub(crate) fn first_hit(
    triangles: impl Iterator<Item = [DVec3; 3]>,
    from: DVec3,
    direction: DVec3,
) -> Option<f64> {
    let hits = triangles.filter_map(|[a, b, c]| {
        let (ab, ac) = (b - a, c - a);
        let across = direction.cross(ac);
        let facing = ab.dot(across);
        if facing.abs() < 1e-12 {
            return None;
        }
        let to = from - a;
        let u = to.dot(across) / facing;
        let over = to.cross(ab);
        let v = direction.dot(over) / facing;
        let distance = ac.dot(over) / facing;
        (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && distance > 0.0).then_some(distance)
    });
    hits.reduce(f64::min)
}

/// An upright volume that changes the ground inside it.
#[derive(Clone, Debug)]
pub struct Area {
    /// Its outline from above, convex, metres along the map's X and Z.
    pub outline: Vec<glam::DVec2>,
    pub low: f64,
    pub high: f64,
    pub kind: AreaKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaKind {
    /// Nothing walks here. Bodies also keep their radius from it.
    Blocked,
    /// A kind of ground, 1 to 253.
    Ground(u8),
}

/// What a tile is built from besides its solids.
#[derive(Clone, Copy, Default)]
pub struct Under<'a> {
    /// What the ground says of the columns under it
    /// ([`crate::columns::wanted`]).
    pub ground: Option<&'a Columns>,
    /// The water there; without it a body walks on the bed.
    pub water: Option<&'a Water<'a>>,
}

impl<'a> From<Option<&'a Columns>> for Under<'a> {
    fn from(ground: Option<&'a Columns>) -> Self {
        Self {
            ground,
            water: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("the navmesh tile at {x}, {z} could not be built: {why}")]
    Failed { x: i32, z: i32, why: String },
}

/// Heights a tile can tell apart. Beyond them it is cut off at the top.
const MAX_RISES: i64 = 60_000;

/// Regions smaller than this many cells, and touching no border, are left out.
const SMALLEST_REGION: u16 = 64;

/// How far a tile reaches past its sides, metres: what a caller gathering
/// solids has to include.
pub fn margin(grid: &Grid) -> f64 {
    f64::from(border(grid)) * f64::from(grid.cell)
}

pub(crate) fn border(grid: &Grid) -> u16 {
    grid.radius + 3
}

/// The box a tile is built from. It has no top or bottom.
pub fn reach(grid: &Grid, key: TileKey) -> (glam::DVec2, glam::DVec2) {
    let (origin, size, margin) = (key.origin(grid), grid.tile_size(), margin(grid));
    (
        glam::DVec2::new(origin.x - margin, origin.z - margin),
        glam::DVec2::new(origin.x + size + margin, origin.z + size + margin),
    )
}

/// The tiles whose [`reach`] touches a box.
pub fn tiles_touching(
    grid: &Grid,
    low: DVec3,
    high: DVec3,
) -> impl Iterator<Item = TileKey> + use<> {
    let edge = DVec3::splat(margin(grid));
    let (from, to) = (
        TileKey::at(grid, low - edge),
        TileKey::at(grid, high + edge),
    );
    (from.z..=to.z).flat_map(move |z| (from.x..=to.x).map(move |x| TileKey { x, z }))
}

struct Input<'a> {
    base: i32,
    top: f32,
    mesh: TriMesh,
    /// Ground told in columns, and the tangent of the steepest walkable.
    columns: Option<(&'a Columns, f32)>,
    water: Option<&'a Water<'a>>,
    /// The planes around each filled solid in space: which way is out, and
    /// how far.
    filled: Vec<Vec<(DVec3, f64)>>,
    within: Vec<(DVec3, DVec3)>,
}

/// The triangles that reach into the tile, from its corner and base.
fn gather<'a, 'c>(
    grid: &Grid,
    key: TileKey,
    solids: impl IntoIterator<Item = &'a Solid>,
    columns: Option<(&'c Columns, f32)>,
    water: Option<&'c Water<'c>>,
) -> Option<Input<'c>> {
    let origin = key.origin(grid);
    let (low, high) = reach(grid, key);
    let mut corners: Vec<[DVec3; 3]> = Vec::new();
    let (mut bottom, mut top) = (f64::MAX, f64::MIN);
    let mut hulls: Vec<Vec<(DVec3, f64)>> = Vec::new();
    for solid in solids {
        if grid.ball.is_some() {
            let near = gather_around(grid, key, solid, &mut |on: [DVec3; 3]| {
                let on = on.map(|at| at - origin);
                bottom = on.iter().fold(bottom, |least, at| least.min(at.y));
                top = on.iter().fold(top, |most, at| most.max(at.y));
                corners.push(on);
            });
            if near && solid.filled {
                hulls.push(planes(solid, solid.origin));
            }
            continue;
        }
        if let Some((from, to)) = solid.bounds().filter(|_| solid.filled) {
            if to.x >= low.x && from.x <= high.x && to.z >= low.y && from.z <= high.y {
                hulls.push(planes(solid, solid.origin));
            }
        }
        let at = solid.origin - origin;
        for triangle in &solid.triangles {
            let world = triangle.map(|i| {
                solid
                    .vertices
                    .get(i as usize)
                    .map_or(DVec3::NAN, |v| at + v.as_dvec3())
            });
            let (min, max) = (
                world[0].min(world[1]).min(world[2]),
                world[0].max(world[1]).max(world[2]),
            );
            let outside = max.x < low.x - origin.x
                || min.x > high.x - origin.x
                || max.z < low.y - origin.z
                || min.z > high.y - origin.z;
            if outside || world.iter().any(|v| !v.is_finite()) {
                continue;
            }
            bottom = bottom.min(min.y);
            top = top.max(max.y);
            corners.push(world);
        }
    }
    let rise = f64::from(grid.rise);
    if let Some((low, high)) = columns.and_then(|(columns, _)| columns.heights()) {
        bottom = bottom.min(f64::from(low) * rise);
        top = top.max(f64::from(high) * rise);
    }
    for level in water.into_iter().flat_map(|water| water.levels) {
        let feet = level - Water::deep(grid);
        bottom = bottom.min(feet - rise);
        top = top.max(feet);
    }
    if bottom > top {
        return None;
    }
    let base = (bottom / rise).floor() - 1.0;
    let top = ((top / rise).ceil() - base + 1.0).min(MAX_RISES as f64 - f64::from(grid.height));
    let lift = DVec3::Y * base * rise;
    let mut mesh = TriMesh::default();
    for world in corners {
        let first = mesh.vertices.len() as u32;
        mesh.vertices
            .extend(world.map(|v| Vec3A::from((v - lift).as_vec3())));
        mesh.indices.push(UVec3::new(first, first + 1, first + 2));
        mesh.area_types.push(AreaType::NOT_WALKABLE);
    }
    // Room above the highest ground for a body to stand in.
    let top = (top + f64::from(grid.height)) * rise;
    Some(Input {
        base: base as i32,
        top: top as f32,
        mesh,
        columns,
        water,
        filled: hulls,
        within: Vec::new(),
    })
}

/// The triangles of a solid near a tile of a ball, as they lie on its map.
/// Straight sides are bent there, so long ones are cut up first. Whether it
/// is near at all.
pub(crate) fn gather_around(
    grid: &Grid,
    key: TileKey,
    solid: &Solid,
    add: &mut impl FnMut([DVec3; 3]),
) -> bool {
    let (low, high) = reach(grid, key);
    let middle = (low + high) * 0.5;
    let middle = DVec3::new(middle.x, 0.0, middle.y);
    let half = DVec3::new(high.x - middle.x, 0.0, high.y - middle.z);
    let way = grid.to_space(middle).normalize();
    // Around the tile's column, however high it is.
    let radius = grid.ball.map_or(0.0, |ball| ball.radius);
    let far = half.length() / radius.max(1.0);
    let is_near = |points: &[DVec3]| {
        let centre = points.iter().sum::<DVec3>() / points.len() as f64;
        let reach = points
            .iter()
            .map(|at| at.distance(centre))
            .fold(0.0, f64::max);
        let up = centre.dot(way);
        up > 0.0 && centre.reject_from(way).length() <= up * far.min(1.5).tan() + reach
            || centre.length() <= reach
    };
    let corner = |i: u32| {
        let vertex = solid.vertices.get(i as usize)?;
        Some(solid.origin + vertex.as_dvec3()).filter(|v| v.is_finite())
    };
    let all: Vec<DVec3> = (0..solid.vertices.len() as u32)
        .filter_map(corner)
        .collect();
    if all.is_empty() || !is_near(&all) {
        return false;
    }
    // Bent by less than half a rise.
    let longest = 2.0 * (radius * f64::from(grid.rise)).sqrt();
    let mut todo: Vec<[DVec3; 3]> = Vec::new();
    for &[a, b, c] in &solid.triangles {
        let (Some(a), Some(b), Some(c)) = (corner(a), corner(b), corner(c)) else {
            continue;
        };
        todo.push([a, b, c]);
        while let Some([a, b, c]) = todo.pop() {
            if !is_near(&[a, b, c]) {
                continue;
            }
            let longer = a.distance(b).max(b.distance(c)).max(c.distance(a));
            if longer > longest {
                let [ab, bc, ca] = [(a + b) * 0.5, (b + c) * 0.5, (c + a) * 0.5];
                todo.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
                continue;
            }
            let on = [a, b, c].map(|at| grid.beside(middle, at));
            if let [Some(a), Some(b), Some(c)] = on {
                add([a, b, c]);
            }
        }
    }
    true
}

/// The planes of a convex solid's sides.
fn planes(solid: &Solid, at: DVec3) -> Vec<(DVec3, f64)> {
    let corner = |i: u32| solid.vertices.get(i as usize).map(|v| at + v.as_dvec3());
    let sides = solid.triangles.iter().filter_map(|&[a, b, c]| {
        let (a, b, c) = (corner(a)?, corner(b)?, corner(c)?);
        let out = (b - a).cross(c - a).try_normalize()?;
        Some((out, out.dot(a)))
    });
    sides.collect()
}

/// `area` as the builder takes it, `grown` metres larger on every side.
fn volume(grid: &Grid, key: TileKey, base: i32, area: &Area, grown: f32) -> ConvexVolume {
    let origin = key.origin(grid);
    let lift = f64::from(base) * f64::from(grid.rise);
    let mut outline: Vec<Vec2> = area
        .outline
        .iter()
        .map(|p| Vec2::new((p.x - origin.x) as f32, (p.y - origin.z) as f32))
        .collect();
    if grown > 0.0 {
        outline = grow(&outline, grown);
    }
    ConvexVolume {
        vertices: outline,
        min_y: (area.low - lift) as f32,
        max_y: (area.high - lift) as f32,
        area: match area.kind {
            AreaKind::Blocked => AreaType::NOT_WALKABLE,
            AreaKind::Ground(ground) => area_of(ground),
        },
    }
}

/// A convex outline with every side pushed out by `by`, corners cut square
/// so a sharp one does not reach far.
fn grow(outline: &[Vec2], by: f32) -> Vec<Vec2> {
    let count = outline.len();
    let twice_area: f32 = (0..count)
        .map(|i| outline[i].perp_dot(outline[(i + 1) % count]))
        .sum();
    let out = if twice_area > 0.0 { 1.0 } else { -1.0 };
    let normal = |i: usize| {
        let side = (outline[(i + 1) % count] - outline[i]).normalize_or_zero();
        Vec2::new(side.y, -side.x) * out
    };
    (0..count)
        .flat_map(|i| {
            let (before, after) = (normal((i + count - 1) % count), normal(i));
            let corner = (before + after).normalize_or_zero();
            // The bevel through the rounded corner's outermost point.
            let reach = |n: Vec2| {
                by * ((1.0 - corner.dot(n)) / corner.perp_dot(n).abs().max(1e-3)).min(1.0)
            };
            let along = |n: Vec2, sign: f32| {
                outline[i] + n * by + Vec2::new(-n.y, n.x) * out * sign * reach(n)
            };
            [along(before, 1.0), along(after, -1.0)]
        })
        .collect()
}

/// The builder's own word for [`SWUM`].
pub(crate) const SWUM_AREA: AreaType = AreaType(SWUM);

fn area_of(ground: u8) -> AreaType {
    if ground == PLAIN_GROUND {
        AreaType::DEFAULT_WALKABLE
    } else {
        AreaType(ground.min(SWUM))
    }
}

fn ground_of(area: AreaType) -> u8 {
    if area == AreaType::DEFAULT_WALKABLE {
        PLAIN_GROUND
    } else {
        area.0
    }
}

/// Build one tile, from `solids` and what else is `under` it. Ground outside
/// every box of `within` is left out; no boxes at all is no limit. `None` when
/// nobody can walk there.
pub fn tile<'a, 'b>(
    body: &Body,
    grid: &Grid,
    key: TileKey,
    solids: impl IntoIterator<Item = &'a Solid>,
    under: impl Into<Under<'b>>,
    areas: &[Area],
    within: &[(DVec3, DVec3)],
) -> Result<Option<Tile>, BuildError> {
    let Under { ground, water } = under.into();
    let slope = body.slope.clamp(0.0, 89.0).to_radians();
    let ground = ground.map(|columns| (columns, slope.tan()));
    let Some(mut input) = gather(grid, key, solids, ground, water) else {
        return Ok(None);
    };
    if grid.ball.is_none() {
        input.mesh.mark_walkable_triangles(slope);
    } else {
        mark_walkable_around(grid, key, &mut input, slope.tan());
    }
    input.within = within.to_vec();
    raster(grid, key, &input, areas, Ground::Built)
}

/// Mark what is not too steep, as it lies on the ground and not on the map.
fn mark_walkable_around(grid: &Grid, key: TileKey, input: &mut Input, steepest: f32) {
    let stretch = grid.stretch(key);
    let mesh = &mut input.mesh;
    for (triangle, area) in mesh.indices.iter().zip(&mut mesh.area_types) {
        let [a, b, c] = triangle.to_array().map(|v| mesh.vertices[v as usize]);
        let out = (b - a).cross(c - a);
        let height = f64::from(a.y) + f64::from(input.base) * f64::from(grid.rise);
        let up = Vec2::new(out.x, out.z) / out.y;
        if out.y > 0.0 && stretch.slope(up) <= steepest * grid.wider(height) {
            *area = AreaType::DEFAULT_WALKABLE;
        }
    }
}

/// The tile at `key` with `areas` cut out of it or changed: what a game does
/// when something moves, from built tiles alone. `built` gives the tile as it
/// was built, and the eight around it, which the edges must keep meeting.
pub fn cut<'a>(
    grid: &Grid,
    key: TileKey,
    built: impl Fn(TileKey) -> Option<&'a Tile>,
    areas: &[Area],
) -> Result<Option<Tile>, BuildError> {
    if built(key).is_none() {
        return Ok(None);
    }
    let mut around = Vec::new();
    for (x, z) in (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))) {
        let next = TileKey {
            x: key.x + x,
            z: key.z + z,
        };
        let there = match (grid.has(next), x, z) {
            (true, ..) => next,
            // Over the edge of a ball's face.
            (_, _, 0) => grid.across(key, usize::from(x > 0)).0,
            (_, 0, _) => grid.across(key, 2 + usize::from(z > 0)).0,
            _ => continue,
        };
        around.extend(built(there).map(|tile| (next, there, tile)));
    }
    let base = around
        .iter()
        .map(|(.., tile)| tile.base)
        .min()
        .unwrap_or_default();
    let mut mesh = TriMesh::default();
    let mut top = 0.0f32;
    for (next, there, tile) in around {
        let first = mesh.vertices.len() as u32;
        // Half a rise down, so a height on a rise's edge does not go up one.
        let lift = ((tile.base - base) as f32 - 0.5) * grid.rise;
        let aside = (next.origin(grid) - key.origin(grid)).as_vec3a() + Vec3A::Y * lift;
        for vertex in &tile.surface {
            let vertex = Vec3A::from_array(if next == there {
                *vertex
            } else {
                let on = there.origin(grid) + Vec3::from_array(*vertex).as_dvec3();
                let height = vertex[1];
                let on = grid.carry(next.origin(grid), DVec3::new(on.x, 0.0, on.z));
                let on = (on - next.origin(grid)).as_vec3();
                [on.x, height, on.z]
            }) + aside;
            top = top.max(vertex.y);
            mesh.vertices
                .push(vertex.max(Vec3A::new(f32::MIN, 0.0, f32::MIN)));
        }
        for polygon in &tile.polygons {
            for triangle in tile.triangles_of(polygon) {
                mesh.indices
                    .push(UVec3::from_array(triangle.map(|v| first + v)));
                mesh.area_types.push(area_of(polygon.ground));
            }
        }
    }
    let top = top + f32::from(grid.height + 2) * grid.rise;
    raster(
        grid,
        key,
        &Input {
            base,
            top,
            mesh,
            columns: None,
            water: None,
            filled: Vec::new(),
            within: Vec::new(),
        },
        areas,
        Ground::Kept,
    )
}

/// Take away the ground outside every box. `at` is where the tile is.
fn keep_within(grid: &Grid, at: DVec3, cells: &mut CompactHeightfield, within: &[(DVec3, DVec3)]) {
    let low = at + Vec3::from(cells.aabb.min).as_dvec3();
    for z in 0..cells.height {
        for x in 0..cells.width {
            for span in cells.cell_at(x, z).index_range() {
                let rise = f32::from(cells.spans[span].y) * cells.cell_height;
                let aside = Vec3::new(
                    (f32::from(x) + 0.5) * cells.cell_size,
                    rise,
                    (f32::from(z) + 0.5) * cells.cell_size,
                );
                let point = grid.to_space(low + aside.as_dvec3());
                if !within
                    .iter()
                    .any(|(from, to)| point.cmpge(*from).all() && point.cmple(*to).all())
                {
                    cells.areas[span] = AreaType::NOT_WALKABLE;
                }
            }
        }
    }
}

/// Take away the ground inside solids that are filled.
fn empty_insides(
    grid: &Grid,
    at: DVec3,
    cells: &mut CompactHeightfield,
    filled: &[Vec<(DVec3, f64)>],
) {
    let low = at + Vec3::from(cells.aabb.min).as_dvec3();
    for z in 0..cells.height {
        for x in 0..cells.width {
            for span in cells.cell_at(x, z).index_range() {
                // A little above the ground, so the top of a solid is outside.
                let above = Vec3::new(f32::from(x) + 0.5, 0.0, f32::from(z) + 0.5)
                    * cells.cell_size
                    + Vec3::Y * (f32::from(cells.spans[span].y) + 1.5) * cells.cell_height;
                let point = grid.to_space(low + above.as_dvec3());
                if filled
                    .iter()
                    .any(|sides| sides.iter().all(|(out, reach)| out.dot(point) < *reach))
                {
                    cells.areas[span] = AreaType::NOT_WALKABLE;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ground {
    /// Level geometry: find where a body fits.
    Built,
    /// A tile's own surface: a body fits all over it.
    Kept,
}

fn raster(
    grid: &Grid,
    key: TileKey,
    input: &Input,
    areas: &[Area],
    ground: Ground,
) -> Result<Option<Tile>, BuildError> {
    let failed = |why: String| BuildError::Failed {
        x: key.x,
        z: key.z,
        why,
    };
    let at = key.origin(grid) + DVec3::Y * f64::from(input.base) * f64::from(grid.rise);
    let radius = grid.stretch(key).radius;
    let border = border(grid);
    let edge = f32::from(border) * grid.cell;
    let size = f32::from(TILE_CELLS) * grid.cell;
    let aabb = Aabb3d {
        min: Vec3::new(-edge, 0.0, -edge).into(),
        max: Vec3::new(size + edge, input.top, size + edge).into(),
    };
    let mut field = HeightfieldBuilder {
        aabb,
        cell_size: grid.cell,
        cell_height: grid.rise,
    }
    .build()
    .map_err(|error| failed(error.to_string()))?;
    // Into the empty field: triangles find their place among what is there.
    if let Some((columns, slope)) = input.columns {
        columns.fill(grid, key, &mut field, input.base, slope);
    }
    field
        .rasterize_triangles(&input.mesh, grid.step)
        .map_err(|error| failed(error.to_string()))?;
    if let Some(water) = input.water {
        let low = at + Vec3::from(field.aabb.min).as_dvec3();
        water.fill(grid, low, &mut field);
    }
    if ground == Ground::Built {
        field.filter_low_hanging_walkable_obstacles(grid.step);
        field.filter_ledge_spans(grid.height, grid.step);
        field.filter_walkable_low_height_spans(grid.height);
    }
    let mut cells = field
        .into_compact(grid.height, grid.step)
        .map_err(|error| failed(error.to_string()))?;
    if !input.filled.is_empty() {
        empty_insides(grid, at, &mut cells, &input.filled);
    }
    if ground == Ground::Built {
        cells.erode_walkable_area(radius);
    }
    if !input.within.is_empty() {
        keep_within(grid, at, &mut cells, &input.within);
    }
    // Kinds of ground first, so a blocked volume wins where they overlap.
    for blocked in [false, true] {
        for area in areas
            .iter()
            .filter(|area| (area.kind == AreaKind::Blocked) == blocked)
        {
            let grown = if blocked {
                f32::from(radius) * grid.cell
            } else {
                0.0
            };
            if area.outline.len() >= 3 {
                let volume = volume(grid, key, input.base, area, grown);
                if blocked {
                    cells.mark_convex_poly_area(&volume);
                    continue;
                }
                // Where they swim they still do.
                let before = cells.areas.clone();
                cells.mark_convex_poly_area(&volume);
                for (now, before) in cells.areas.iter_mut().zip(before) {
                    if before == SWUM_AREA {
                        *now = before;
                    }
                }
            }
        }
    }
    cells.build_distance_field();
    cells
        .build_regions(border, SMALLEST_REGION, 400)
        .map_err(|error| failed(error.to_string()))?;
    let polygons = cells
        .build_contours(1.3, 80, BuildContoursFlags::default())
        .into_polygon_mesh(6)
        .map_err(|error| failed(error.to_string()))?;
    if polygons.polygon_count() == 0 {
        return Ok(None);
    }
    let surface = DetailNavmesh::new(&polygons, &cells, grid.cell * 6.0, grid.rise)
        .map_err(|error| failed(error.to_string()))?;

    let mut tile = Tile {
        base: input.base,
        vertices: polygons.vertices.iter().map(|v| v.to_array()).collect(),
        ..Default::default()
    };
    // The builder lifts the surface by a rise; the polygons' own heights do not have that.
    tile.surface = surface
        .vertices
        .iter()
        .map(|v| [v.x, v.y - grid.rise, v.z])
        .collect();
    for (index, corners) in polygons.polygons().enumerate() {
        let first = tile.corners.len() as u32;
        tile.corners.extend(corners);
        let count = (tile.corners.len() as u32 - first) as u8;
        let edges =
            &polygons.polygon_neighbors[index * usize::from(polygons.max_vertices_per_polygon)..];
        tile.neighbours.extend(
            edges[..usize::from(count)]
                .iter()
                .map(|&n| if n & 0x8000 != 0 { NO_POLYGON } else { n }),
        );
        let shape = &surface.meshes[index];
        let first_triangle = tile.triangles.len() as u32;
        let triangles = &surface.triangles[shape.base_triangle_index as usize..]
            [..shape.triangle_count as usize];
        tile.triangles.extend(
            triangles
                .iter()
                .map(|t| t.map(|v| shape.base_vertex_index + u32::from(v))),
        );
        tile.polygons.push(Polygon {
            first,
            count,
            ground: ground_of(polygons.areas[index]),
            first_triangle,
            triangles: shape.triangle_count,
        });
    }
    debug_assert!(tile.is_sound());
    Ok(Some(tile))
}
