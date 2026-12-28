//! Ground that goes all the way round a ball, laid out flat.
//!
//! A ball is cut into the six faces of a cube around it, each by equal
//! angles, and each face is a map: a square of tiles like any other ground,
//! height above the ball's radius as `y`. The six maps lie side by side, far
//! enough apart never to touch, so tiles, walls and who is near whom work on
//! them as on a flat level. What crosses from one face to another is worked
//! out here: which tiles meet at an edge, and where a point of one map is on
//! another.
//!
//! So there are two kinds of points. On a *map* is where bodies walk. In
//! *space* is where things are, in metres around the ball's middle: ways are
//! looked for there, along great circles. On flat ground both are the same.
//!
//! A map is true at a face's middle. Its metres are up to 1.5 of the ground's
//! at the corners ([`Stretch`]), never less than one.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

use glam::{DVec2, DVec3, Vec2};

use crate::body::{Body, Grid, TILE_CELLS};
use crate::tile::TileKey;

/// The way out of each face, and the ways x and z run on its map. They are
/// the faces of the engine's round columns (`pulsar_solids::round`), whose
/// first angle is z here and the second x, or the map would be mirrored.
const FACES: [[DVec3; 3]; 6] = [
    [DVec3::X, DVec3::Y, DVec3::NEG_Z],
    [DVec3::NEG_X, DVec3::Y, DVec3::Z],
    [DVec3::Y, DVec3::NEG_Z, DVec3::X],
    [DVec3::NEG_Y, DVec3::Z, DVec3::X],
    [DVec3::Z, DVec3::Y, DVec3::X],
    [DVec3::NEG_Z, DVec3::Y, DVec3::NEG_X],
];

/// How many maps would fit from one map's corner to the next one's.
const APART: i32 = 3;

/// The most metres of a map to one of the ground.
pub(crate) const MOST: f64 = 1.5;

/// How far a line on a map may bend from the great circle, metres.
const BEND: f64 = 0.01;

/// The ball a grid goes round.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ball {
    /// Metres from its middle to where heights are 0.
    pub radius: f64,
    /// Tiles along a face.
    pub tiles: i32,
}

/// A point as it is seen from somewhere.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    /// On the map of who looks: the point, or as much of the way there as is
    /// straight on the map.
    pub to: DVec3,
    /// Metres to the point along the ground, hills left out.
    pub aside: f64,
    /// Whether `to` is the point itself.
    pub whole: bool,
}

/// How the ground under a tile lies to its map.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stretch {
    /// A body's radius in cells, in the direction where they are narrowest.
    pub radius: u16,
    /// What a slope on the map is squared on the ground: of x, of both, of z.
    slope: [f32; 3],
}

impl Stretch {
    /// How steep the ground is that rises by `up` for every metre of the map.
    pub fn slope(&self, up: Vec2) -> f32 {
        let [x, both, z] = self.slope;
        (x * up.x * up.x + 2.0 * both * up.x * up.y + z * up.y * up.y)
            .max(0.0)
            .sqrt()
    }
}

impl Grid {
    /// A grid all the way round a ball of `radius` metres.
    pub fn around(body: &Body, detail: f32, radius: f64) -> Self {
        Self::of(body, detail).bent(body.radius, radius)
    }

    /// A flat grid for bodies `wide` to each side as it is all the way round a
    /// ball of `radius` metres.
    pub(crate) fn bent(self, wide: f32, radius: f64) -> Self {
        let side = FRAC_PI_2 * radius.max(1.0);
        let tiles = (side / self.tile_size()).ceil().clamp(1.0, 1e8);
        let cell = (side / tiles / f64::from(TILE_CELLS)) as f32;
        Self {
            cell,
            radius: (wide * MOST as f32 / cell).ceil() as u16,
            ball: Some(Ball {
                radius,
                tiles: tiles as i32,
            }),
            ..self
        }
    }

    /// The point `share` of the way from one in space to another, as level
    /// between them as they are: round the ball, not through it.
    #[inline]
    pub fn between(&self, from: DVec3, to: DVec3, share: f64) -> DVec3 {
        if self.ball.is_none() {
            return from.lerp(to, share);
        }
        from.slerp(to, share)
    }

    /// Whether there is a place on the ground for this tile.
    pub fn has(&self, key: TileKey) -> bool {
        self.ball.is_none_or(|ball| {
            let across = APART * ball.tiles;
            (0..ball.tiles).contains(&key.z)
                && (0..6 * across).contains(&key.x)
                && key.x % across < ball.tiles
        })
    }

    /// Every tile there is on a ball. Flat ground has no end.
    pub fn all(&self) -> impl Iterator<Item = TileKey> + use<> {
        let tiles = self.ball.map_or(0, |ball| ball.tiles);
        (0..6).flat_map(move |face| {
            (0..tiles).flat_map(move |z| {
                (0..tiles).map(move |x| TileKey {
                    x: face * APART * tiles + x,
                    z,
                })
            })
        })
    }

    /// The face whose map a point is on or beside.
    fn face(&self, ball: &Ball, x: f64) -> usize {
        let faces = x / (self.tile_size() * f64::from(ball.tiles));
        ((faces - 0.5) / f64::from(APART)).round().clamp(0.0, 5.0) as usize
    }

    /// Whether two points are on the same map.
    pub(crate) fn is_one_map(&self, a: DVec3, b: DVec3) -> bool {
        let face = |ball: &Ball, at: DVec3| self.face(ball, at.x);
        self.ball
            .is_none_or(|ball| face(&ball, a) == face(&ball, b))
    }

    /// A point's face, and its angles from the face's middle along x and z.
    pub fn angles(&self, map: DVec3) -> Option<(u8, [f64; 2])> {
        let ball = self.ball?;
        let face = self.face(&ball, map.x);
        let tiles = f64::from(ball.tiles);
        let first = face as f64 * f64::from(APART) * tiles;
        let angle =
            |at: f64, first: f64| ((at / self.tile_size() - first) / tiles - 0.5) * FRAC_PI_2;
        Some((face as u8, [angle(map.x, first), angle(map.z, 0.0)]))
    }

    /// Where a point of a map is.
    #[inline]
    pub fn to_space(&self, map: DVec3) -> DVec3 {
        match &self.ball {
            None => map,
            Some(ball) => self.out(ball, map),
        }
    }

    fn out(&self, ball: &Ball, map: DVec3) -> DVec3 {
        let Some((face, angles)) = self.angles(map) else {
            return map;
        };
        let [out, x, z] = FACES[usize::from(face)];
        let [a, b] = angles.map(f64::tan);
        (out + x * a + z * b).normalize() * (ball.radius + map.y)
    }

    /// Where on the maps a point is.
    #[inline]
    pub fn to_map(&self, space: DVec3) -> DVec3 {
        let Some(ball) = &self.ball else { return space };
        let map = self.on_face(ball, face_of(space), space);
        map.unwrap_or_default()
    }

    /// Where a point would be on a face's map if that went on past its edge;
    /// `None` for one round the ball from there.
    fn on_face(&self, ball: &Ball, face: usize, space: DVec3) -> Option<DVec3> {
        let [out, x, z] = FACES[face].map(|side| side.dot(space));
        if out <= 0.0 {
            return None;
        }
        let tiles = f64::from(ball.tiles);
        let first = face as f64 * f64::from(APART) * tiles;
        let along = |way: f64, first: f64| {
            (first + (way.atan2(out) / FRAC_PI_2 + 0.5) * tiles) * self.tile_size()
        };
        Some(DVec3::new(
            along(x, first),
            space.length() - ball.radius,
            along(z, 0.0),
        ))
    }

    /// A point as it would be on the map that `on` is on.
    pub fn beside(&self, on: DVec3, space: DVec3) -> Option<DVec3> {
        let Some(ball) = &self.ball else {
            return Some(space);
        };
        self.on_face(ball, self.face(ball, on.x), space)
    }

    /// The same between two maps, for a point near both.
    pub(crate) fn carry(&self, on: DVec3, map: DVec3) -> DVec3 {
        if self.is_one_map(on, map) {
            return map;
        }
        self.beside(on, self.to_space(map)).unwrap_or(map)
    }

    /// The tile that meets a tile's `side`, the side of it that does, and
    /// whether cells along that count the other way.
    pub fn across(&self, key: TileKey, side: usize) -> (TileKey, usize, bool) {
        let next = key.beside(side);
        if self.has(next) || !self.has(key) {
            return (next, side ^ 1, false);
        }
        // Both ends of the side, a hair past it, as the other map has them.
        let size = self.tile_size();
        let ends = [0.25, 0.75].map(|along| {
            let past = if side % 2 == 1 { 1.0 + 1e-3 } else { -1e-3 };
            let (x, z) = if side < 2 {
                (past, along)
            } else {
                (along, past)
            };
            let at = key.origin(self) + DVec3::new(x, 0.0, z) * size;
            self.to_map(self.to_space(at))
        });
        let there = TileKey::at(self, ends[0]);
        let [low, high] = ends.map(|end| (end - there.origin(self)) / size);
        let is_x = (low.x - high.x).abs() < 0.25;
        let (at, way) = if is_x {
            (low.x, high.z - low.z)
        } else {
            (low.z, high.x - low.x)
        };
        let theirs = 2 * usize::from(!is_x) + usize::from(at > 0.5);
        (there, theirs, way < 0.0)
    }

    /// `map` on every map that has ground within `reach` metres of it.
    pub(crate) fn maps(&self, map: DVec3, reach: f64) -> impl Iterator<Item = DVec3> + use<> {
        let mut found = [Some(map), None, None, None, None, None, None];
        if let Some(ball) = &self.ball {
            let side = self.tile_size() * f64::from(ball.tiles);
            let near = |at: DVec3, within: f64| {
                let first = self.face(ball, at.x) as f64 * f64::from(APART) * side;
                let depth = |at: f64| at.min(side - at);
                depth(at.x - first).min(depth(at.z)) >= within
            };
            if !near(map, reach * MOST) {
                let (own, space) = (self.face(ball, map.x), self.to_space(map));
                for face in (0..6).filter(|&face| face != own) {
                    found[face + 1] = self
                        .on_face(ball, face, space)
                        .filter(|&at| near(at, -reach * MOST));
                }
            }
        }
        found.into_iter().flatten()
    }

    /// How the ground lies to the map under a tile.
    pub(crate) fn stretch(&self, key: TileKey) -> Stretch {
        let size = self.tile_size();
        let middle = key.origin(self) + DVec3::new(0.5, 0.0, 0.5) * size;
        let Some((_, angles)) = self.angles(middle) else {
            return Stretch {
                radius: self.radius,
                slope: [1.0, 0.0, 1.0],
            };
        };
        // Where the tile is furthest from the face's middle.
        let half = size / self.ball.map_or(1.0, |ball| ball.radius) * 0.5;
        let far = angles.map(|angle| (angle.abs() + half).min(FRAC_PI_4));
        let narrow = |[a, b]: [f64; 2]| {
            let [a, b] = [a, b].map(f64::tan);
            let around = 1.0 + a * a + b * b;
            // How far a metre of x and one of z go, and how much alike.
            let x = (1.0 + a * a) * (1.0 + b * b).sqrt() / around;
            let z = (1.0 + b * b) * (1.0 + a * a).sqrt() / around;
            let both = -a * b * (1.0 + a * a) * (1.0 + b * b) / (around * around);
            [x * x, both, z * z]
        };
        let least = |[x, both, z]: [f64; 3]| {
            let half = (x + z) * 0.5;
            (half - ((x - z) * 0.5).hypot(both)).max(0.0).sqrt()
        };
        let least = least(narrow(far)).min(least(narrow(angles)));
        let [x, both, z] = narrow(angles);
        let whole = x * z - both * both;
        let cells = f64::from(self.radius) / MOST / least - 1e-3;
        Stretch {
            radius: (cells.ceil() as u16).min(self.radius),
            slope: [z / whole, -both / whole, x / whole].map(|part| part as f32),
        }
    }

    /// Up at a point in space, and the ways x and z of the ground run there:
    /// level and at right angles, x as it runs on the map the point is on.
    #[inline]
    pub fn frame(&self, space: DVec3) -> [DVec3; 3] {
        if self.ball.is_none() {
            return [DVec3::Y, DVec3::X, DVec3::Z];
        }
        Self::frame_on_ball(space)
    }

    fn frame_on_ball(space: DVec3) -> [DVec3; 3] {
        let up = space.normalize();
        let x = FACES[face_of(space)][1].reject_from(up).normalize();
        [up, x, x.cross(up)]
    }

    /// Where on the map `here` is on one gets by going `by` metres over the
    /// ground, along its x and z there.
    #[inline]
    pub fn stepped(&self, here: DVec3, by: DVec2) -> DVec3 {
        if self.ball.is_none() {
            return here + DVec3::new(by.x, 0.0, by.y);
        }
        self.stepped_on_ball(here, by)
    }

    fn stepped_on_ball(&self, here: DVec3, by: DVec2) -> DVec3 {
        let from = self.to_space(here);
        let [_, x, z] = self.frame(from);
        let there = self.beside(here, from + x * by.x + z * by.y);
        there.unwrap_or(here).with_y(here.y)
    }

    /// The metres over the ground from `here` to a place near it, on any map,
    /// along the ground's x and z at `here`.
    #[inline]
    pub fn way(&self, here: DVec3, there: DVec3) -> DVec2 {
        if self.ball.is_none() {
            return flat(there - here);
        }
        self.way_on_ball(here, there)
    }

    fn way_on_ball(&self, here: DVec3, there: DVec3) -> DVec2 {
        let from = self.to_space(here);
        let [_, x, z] = self.frame(from);
        let way = self.to_space(there) - from;
        DVec2::new(x.dot(way), z.dot(way))
    }

    /// A way over the ground at `from` as it is told at `to`, near it.
    pub fn turned(&self, from: DVec3, to: DVec3, way: DVec2) -> DVec2 {
        if self.ball.is_none() {
            return way;
        }
        let (from, to) = (self.to_space(from), self.to_space(to));
        if face_of(from) == face_of(to) {
            return way;
        }
        let ([_, x, z], [_, there_x, there_z]) = (self.frame(from), self.frame(to));
        let along = x * way.x + z * way.y;
        DVec2::new(there_x.dot(along), there_z.dot(along)).normalize_or_zero() * way.length()
    }

    /// The tiles of a ball within `reach` metres of a point in space.
    pub fn near(&self, space: DVec3, reach: f64) -> Vec<TileKey> {
        // To the middle of a tile that `reach` only just touches.
        let within = reach + self.tile_size();
        let mut found = Vec::new();
        for map in self.maps(self.to_map(space), within) {
            let edge = DVec3::new(within, 0.0, within) * MOST;
            let (low, high) = (TileKey::at(self, map - edge), TileKey::at(self, map + edge));
            for z in low.z.max(0)..=high.z.min(self.ball.map_or(0, |ball| ball.tiles - 1)) {
                let keys = (low.x..=high.x).map(|x| TileKey { x, z });
                found.extend(keys.filter(|&key| self.has(key) && self.is_near(key, space, reach)));
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Whether [`Self::near`] has this tile.
    pub fn is_near(&self, key: TileKey, space: DVec3, reach: f64) -> bool {
        self.away(key, space) <= reach + self.tile_size()
    }

    /// Metres round the ball from the middle of a tile to a point in space.
    pub fn away(&self, key: TileKey, space: DVec3) -> f64 {
        let middle = key.origin(self) + DVec3::new(0.5, 0.0, 0.5) * self.tile_size();
        self.around_to(self.to_space(middle), space)
    }

    /// How much longer a way is at `height` than at height 0.
    pub(crate) fn wider(&self, height: f64) -> f32 {
        self.ball
            .map_or(1.0, |ball| (1.0 + height / ball.radius).max(0.1) as f32)
    }

    /// Metres between two points in space, going round the ball.
    #[inline]
    pub fn distance(&self, a: DVec3, b: DVec3) -> f64 {
        if self.ball.is_none() {
            return a.distance(b);
        }
        self.distance_on_ball(a, b)
    }

    fn distance_on_ball(&self, a: DVec3, b: DVec3) -> f64 {
        let (up, down) = (a.length(), b.length());
        self.around_to(a, b).hypot(up - down)
    }

    /// The same without their heights.
    pub fn around_to(&self, a: DVec3, b: DVec3) -> f64 {
        let (up, down) = (a.length(), b.length());
        let apart = (a / up).distance(b / down);
        (apart * 0.5).min(1.0).asin() * (up + down)
    }

    /// Whether going from `apex` to `a` one turns to get to `b`: above zero
    /// one way, below it the other.
    pub(crate) fn turn(&self, apex: DVec3, a: DVec3, b: DVec3) -> f64 {
        if self.ball.is_none() {
            return flat(a - apex).perp_dot(flat(b - apex));
        }
        -apex.dot((a - apex).cross(b - apex))
    }

    /// The point of an opening nearest the straight way from `at` to `goal`.
    #[inline]
    pub(crate) fn toward(&self, opening: [DVec3; 2], at: DVec3, goal: DVec3) -> DVec3 {
        let part = if self.ball.is_none() {
            let [a, b] = opening.map(flat);
            let (from, along) = (flat(at), flat(goal) - flat(at));
            let side = b - a;
            let turn = side.perp_dot(along);
            if turn.abs() > 1e-9 {
                (from - a).perp_dot(along) / turn
            } else {
                (from - a).dot(side) / side.length_squared().max(1e-12)
            }
        } else {
            Self::part_on_ball(&opening, at, goal)
        };
        opening[0].lerp(opening[1], part.clamp(0.0, 1.0))
    }

    /// How far along an opening the plane of the great circle meets it.
    fn part_on_ball(&[a, b]: &[DVec3; 2], at: DVec3, goal: DVec3) -> f64 {
        let plane = at.cross(goal).normalize_or_zero();
        let (first, last) = (plane.dot(a), plane.dot(b));
        if (first - last).abs() > 1e-9 {
            first / (first - last)
        } else {
            (at - a).dot(b - a) / (b - a).length_squared().max(1e-12)
        }
    }

    /// `point`, in space, as it is seen from `here`, on a map.
    pub(crate) fn view(&self, here: DVec3, point: DVec3) -> View {
        let Some(ball) = &self.ball else {
            return View {
                to: point,
                aside: flat(point).distance(flat(here)),
                whole: true,
            };
        };
        let from = self.to_space(here);
        let aside = self.around_to(from, point);
        // As far as the two ways keep together.
        let far = (8.0 * BEND * ball.radius).sqrt();
        let whole = aside <= far;
        let seen = if whole {
            point
        } else {
            let up = from.normalize();
            let way = point
                .reject_from(up)
                .normalize_or(up.any_orthonormal_vector());
            let (sin, cos) = (far / ball.radius).sin_cos();
            (up * cos + way * sin) * from.length()
        };
        View {
            to: self.beside(here, seen).unwrap_or(here),
            aside,
            whole,
        }
    }
}

/// The face a point in space is over.
fn face_of(space: DVec3) -> usize {
    let size = space.abs();
    let axis = if size.x >= size.y && size.x >= size.z {
        0
    } else if size.y >= size.z {
        1
    } else {
        2
    };
    2 * axis + usize::from(space[axis] <= 0.0)
}

fn flat(point: DVec3) -> DVec2 {
    DVec2::new(point.x, point.z)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(radius: f64) -> Grid {
        Grid::around(&Body::default(), 1.0, radius)
    }

    /// Ways all over a ball.
    fn ways() -> impl Iterator<Item = DVec3> {
        (1..3000).map(|n| {
            let n = f64::from(n);
            DVec3::new((n * 0.7).sin(), (n * 1.3).cos(), (n * 2.1).sin()).normalize()
        })
    }

    #[test]
    fn a_point_and_its_place_on_a_map_are_one_another() {
        for radius in [15.0, 900.0, 6_371_000.0] {
            let grid = grid(radius);
            for (n, way) in ways().enumerate() {
                let point = way * (radius + n as f64 % 7.0);
                let map = grid.to_map(point);
                assert!(grid.has(TileKey::at(&grid, map)), "{map}");
                assert!(grid.to_space(map).distance(point) < radius * 1e-12 + 1e-6);
            }
        }
    }

    #[test]
    fn a_map_is_not_mirrored() {
        for [out, x, z] in FACES {
            assert_eq!(x.cross(out), z);
        }
    }

    #[test]
    fn tiles_meet_side_to_side_all_over() {
        for radius in [4.0, 15.0, 60.0] {
            let grid = grid(radius);
            let size = grid.tile_size();
            for key in grid.all() {
                for side in 0..4 {
                    let (other, theirs, turned) = grid.across(key, side);
                    assert!(grid.has(other) && other != key);
                    assert_eq!(grid.across(other, theirs), (key, side, turned));
                    // A point of the side is the same one on both.
                    let on = |key: TileKey, side: usize, along: f64| {
                        let past = if side % 2 == 1 { size } else { 0.0 };
                        let (x, z) = if side < 2 {
                            (past, along)
                        } else {
                            (along, past)
                        };
                        // To the map's own side of its edge.
                        let middle = key.origin(&grid) + DVec3::new(0.5, 0.0, 0.5) * size;
                        let at = key.origin(&grid) + DVec3::new(x, 0.0, z);
                        grid.to_space(at.lerp(middle, 1e-9))
                    };
                    let along = size * 0.2;
                    let there = if turned { size - along } else { along };
                    let apart = on(key, side, along).distance(on(other, theirs, there));
                    assert!(apart < 1e-6, "{key:?} {side}: {apart}");
                }
            }
        }
    }

    #[test]
    fn distances_go_round() {
        let grid = grid(100.0);
        let quarter = grid.distance(DVec3::X * 100.0, DVec3::Y * 100.0);
        assert!((quarter - 100.0 * FRAC_PI_2).abs() < 1e-9);
        let half = grid.distance(DVec3::X * 100.0, DVec3::X * -100.0);
        assert!((half - 200.0 * FRAC_PI_2).abs() < 1e-6);
    }

    #[test]
    fn a_tile_knows_how_its_ground_is_stretched() {
        let grid = grid(500.0);
        let body = Body::default();
        for key in grid.all().step_by(37) {
            let stretch = grid.stretch(key);
            let middle = key.origin(&grid) + DVec3::new(0.5, 0.0, 0.5) * grid.tile_size();
            for turn in 0..12 {
                let way = DVec2::from_angle(f64::from(turn) * 0.5);
                let step = DVec3::new(way.x, 0.0, way.y) * 0.01;
                let on = grid.to_space(middle).distance(grid.to_space(middle + step)) / 0.01;
                assert!(on > 1.0 / MOST - 1e-3 && on < 1.0 / 0.86, "{on}");
                // A body keeps its radius from what stands across that way.
                assert!(
                    f64::from(stretch.radius) * f64::from(grid.cell) * on
                        >= f64::from(body.radius) - 1e-3
                );
                // Ground that rises along it is as steep as it is.
                let up = |at: DVec3| {
                    let of = at - middle;
                    0.3 * (of.x * way.x + of.z * way.y)
                };
                let steepest = (0..720)
                    .map(|turn| {
                        let way = DVec2::from_angle(f64::from(turn) * 0.01);
                        let there = middle + DVec3::new(way.x, 0.0, way.y) * 0.01;
                        up(there) / grid.to_space(middle).distance(grid.to_space(there))
                    })
                    .fold(0.0, f64::max);
                let said = stretch.slope((way * 0.3).as_vec2());
                assert!(
                    (f64::from(said) - steepest).abs() < 2e-3,
                    "{said} for {steepest}"
                );
            }
        }
    }

    #[test]
    fn what_is_far_is_seen_the_shortest_way() {
        let grid = grid(200.0);
        let here = grid.to_map(ways().nth(5).unwrap_or(DVec3::X) * 200.0);
        let from = grid.to_space(here);
        for way in ways().step_by(97) {
            let point = way * 200.0;
            let view = grid.view(here, point);
            let to = grid.to_space(view.to);
            let went = grid.distance(from, to);
            assert!((went + grid.distance(to, point) - view.aside).abs() < 1e-6);
            assert_eq!(view.whole, to.distance(point) < 1e-6);
        }
    }
}
