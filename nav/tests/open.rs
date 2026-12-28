//! Ways through open space keep a body out of everything solid, and find the
//! holes in it.

use std::sync::Arc;

use glam::{DQuat, DVec3, Vec3, dvec3};
use npcs_nav::build::{self, Solid};
use npcs_nav::open::{self, NoFlight, OpenSpace, OpenTile};
use npcs_nav::{Columns, Grid, TileKey, columns};

const BODY: (f32, f32) = (0.5, 1.0);

/// A box around `middle`, turned.
fn block(middle: DVec3, half: Vec3, turn: DQuat) -> Solid {
    let corner = |i: u32| {
        let side = |bit: u32| if i & bit == 0 { -1.0 } else { 1.0 };
        let at = half * Vec3::new(side(1), side(2), side(4));
        (turn * at.as_dvec3()).as_vec3()
    };
    let faces = [
        [2, 6, 7, 3],
        [0, 1, 5, 4],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    Solid {
        origin: middle,
        vertices: (0..8).map(corner).collect(),
        triangles: (faces.iter())
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect(),
        filled: true,
    }
}

fn wall(middle: DVec3, half: Vec3) -> Solid {
    block(middle, half, DQuat::IDENTITY)
}

fn tile(grid: &Grid, key: TileKey, solids: &[Solid]) -> Arc<OpenTile> {
    Arc::new(OpenTile::new(grid, key, solids, None, None))
}

/// Tiles `reach` each way around the origin.
fn space(solids: &[Solid], reach: i32) -> OpenSpace {
    let grid = open::grid(BODY.0, BODY.1, None);
    let mut space = OpenSpace::new(grid);
    for z in -reach..reach {
        for x in -reach..reach {
            let key = TileKey { x, z };
            space.insert(key, tile(&grid, key, solids));
        }
    }
    space
}

/// How far the middle of a body is out of the nearest of `blocks`: turned boxes,
/// each as its middle, half its size and its turn. Below zero it is in one.
fn clearance(at: DVec3, blocks: &[(DVec3, Vec3, DQuat)]) -> f64 {
    // An upright cylinder, by points on its rim.
    let near = |(middle, half, _): &&(DVec3, Vec3, DQuat)| {
        middle.distance(at) < f64::from(half.length()) + 2.0
    };
    let blocks: Vec<_> = blocks.iter().filter(near).collect();
    let rim = (0..16).flat_map(|i| {
        let (sin, cos) = (f64::from(i) / 16.0 * std::f64::consts::TAU).sin_cos();
        let (radius, half) = (f64::from(BODY.0), f64::from(BODY.1) * 0.5);
        [-half, 0.0, half].map(|up| at + dvec3(cos * radius, up, sin * radius))
    });
    let off = |point: DVec3| {
        let depths = blocks.iter().map(|(middle, half, turn)| {
            let off = (turn.inverse() * (point - middle)).abs() - half.as_dvec3();
            off.max_element()
        });
        depths.fold(f64::INFINITY, f64::min)
    };
    rim.map(off).fold(off(at), f64::min)
}

fn noise(n: u32) -> f64 {
    let bits = (n ^ (n >> 7)).wrapping_mul(0x9E37_79B1);
    f64::from((bits ^ (bits >> 15)).wrapping_mul(0x85EB_CA6B) >> 8) / f64::from(1 << 24)
}

fn places(n: u32, across: DVec3) -> DVec3 {
    let part = |k: u32| noise(n * 7 + k) * 2.0 - 1.0;
    dvec3(part(1), part(2), part(3)) * across
}

#[test]
fn no_way_goes_through_anything_at_any_angle() {
    let blocks: Vec<(DVec3, Vec3, DQuat)> = (0..90)
        .map(|n| {
            let at = places(n, dvec3(55.0, 20.0, 55.0));
            let size = |k: u32| (noise(n * 11 + k) * 6.0 + 0.02) as f32;
            let turn = DQuat::from_euler(
                glam::EulerRot::XYZ,
                noise(n + 400) * 6.0,
                noise(n + 500) * 6.0,
                noise(n + 600) * 6.0,
            );
            (at, Vec3::new(size(1), size(2), size(3)), turn)
        })
        .collect();
    let solids: Vec<Solid> = (blocks.iter())
        .map(|&(at, half, turn)| block(at, half, turn))
        .collect();
    let space = space(&solids, 2);
    let (mut found, mut bent) = (0, 0);
    for n in 0..300 {
        let [from, to] = [1000 + n * 2, 1001 + n * 2].map(|n| places(n, dvec3(50.0, 20.0, 50.0)));
        if space.is_open(from) != Some(true) || space.is_open(to) != Some(true) {
            continue;
        }
        let flight = space.flight(from, to).expect("both ends are open");
        if flight.partial {
            continue;
        }
        found += 1;
        bent += usize::from(flight.points.len() > 2);
        assert_eq!(
            (flight.points[0], *flight.points.last().unwrap()),
            (from, to)
        );
        assert!(flight.lacks.is_empty());
        for pair in flight.points.windows(2) {
            let steps = (pair[0].distance(pair[1]) / 0.1).ceil() as u32;
            for step in 0..=steps {
                let at = pair[0].lerp(pair[1], f64::from(step) / f64::from(steps));
                let off = clearance(at, &blocks);
                assert!(off > -1e-3, "{at} is {off} from something, way {n}");
            }
        }
    }
    assert!(
        found > 150 && bent > 60,
        "{found} ways, {bent} around things"
    );
}

/// A wall right across, with one hole in it.
fn wall_with_a_hole() -> Vec<Solid> {
    vec![
        wall(dvec3(0.0, 0.0, -60.0), Vec3::new(0.25, 500.0, 58.0)),
        wall(dvec3(0.0, 0.0, 66.0), Vec3::new(0.25, 500.0, 60.0)),
        wall(dvec3(0.0, -245.0, 2.0), Vec3::new(0.25, 250.0, 4.0)),
        wall(dvec3(0.0, 259.0, 2.0), Vec3::new(0.25, 250.0, 4.0)),
    ]
}

#[test]
fn it_finds_the_hole_in_a_wall_and_takes_the_short_way_through() {
    let space = space(&wall_with_a_hole(), 3);
    let (from, to) = (dvec3(-30.0, 0.0, -20.0), dvec3(30.0, 0.0, -20.0));
    let flight = space.flight(from, to).unwrap();
    assert!(!flight.partial, "{flight:?}");
    // The hole is from 5 to 9 up and from -2 to 6 along: the nearest corner a
    // body fits past is half a metre inside it.
    let corner = [-0.75, 0.75].map(|x| dvec3(x, 5.5, -1.5));
    let best = from.distance(corner[0]) + 1.5 + corner[1].distance(to);
    let longer = flight.length / best;
    assert!((0.999..1.03).contains(&longer), "{longer}: {flight:?}");
}

#[test]
fn what_is_thinner_than_a_column_is_in_the_way() {
    // A pane that no column has its middle on, and one of no thickness at all.
    for thick in [0.005, 0.0] {
        let pane = wall(dvec3(0.13, 0.0, 0.0), Vec3::new(thick, 5.0, 5.0));
        let space = space(&[pane], 2);
        let (from, to) = (dvec3(-10.0, 0.0, 0.0), dvec3(10.0, 0.0, 0.0));
        assert!(!space.is_clear(from, to));
        let flight = space.flight(from, to).unwrap();
        assert!(!flight.partial && flight.length > 21.0, "{flight:?}");
        let past = space.open_until(from, to) * 20.0 - 10.0;
        assert!((-1.0..=-0.37).contains(&past), "it stops at {past}");
    }
}

#[test]
fn a_room_without_a_door_is_reached_as_near_as_can_be() {
    let sides = [
        (dvec3(0.0, 5.0, 0.0), Vec3::new(5.0, 0.5, 5.0)),
        (dvec3(0.0, -5.0, 0.0), Vec3::new(5.0, 0.5, 5.0)),
        (dvec3(5.0, 0.0, 0.0), Vec3::new(0.5, 5.5, 5.5)),
        (dvec3(-5.0, 0.0, 0.0), Vec3::new(0.5, 5.5, 5.5)),
        (dvec3(0.0, 0.0, 5.0), Vec3::new(5.5, 5.5, 0.5)),
        (dvec3(0.0, 0.0, -5.0), Vec3::new(5.5, 5.5, 0.5)),
    ];
    let solids = sides.map(|(at, half)| wall(at, half));
    let space = space(&solids, 2);
    let flight = space.flight(dvec3(-40.0, 0.0, 3.0), DVec3::ZERO).unwrap();
    assert!(flight.partial && flight.looked_at < 600, "{flight:?}");
    let end = *flight.points.last().unwrap();
    let off = end.abs().max_element();
    assert!((6.0..7.5).contains(&off), "it ends at {end}");
    // Out of the room it is the same.
    let out = space.flight(DVec3::ZERO, dvec3(-40.0, 0.0, 3.0)).unwrap();
    assert!(out.partial && out.looked_at < 50, "{out:?}");
    // In what is solid all through there is no room at all.
    let rock = [wall(DVec3::ZERO, Vec3::splat(12.0))];
    let shut = self::space(&rock, 2).flight(dvec3(-40.0, 0.0, 0.0), DVec3::ZERO);
    assert_eq!(shut, Err(NoFlight::GoalShut));
}

#[test]
fn a_place_that_is_shut_is_left_for_the_nearest_open_one() {
    let space = space(&[wall(DVec3::ZERO, Vec3::new(10.0, 1.0, 10.0))], 1);
    // On its top, where a body's middle has no room yet.
    let from = dvec3(0.0, 1.1, 0.0);
    let there = space.nearest(from, 3.0).unwrap();
    assert!(there.abs_diff_eq(dvec3(0.0, 1.5, 0.0), 0.26), "{there}");
    let flight = space.flight(from, dvec3(0.0, 20.0, 0.0)).unwrap();
    assert_eq!(flight.points[0], from);
    assert!(!flight.partial);
}

#[test]
fn it_flies_on_where_nothing_is_known_and_says_so() {
    let solids = wall_with_a_hole();
    let mut space = space(&solids, 3);
    let grid = *space.grid();
    let (from, to) = (dvec3(-30.0, 0.0, -20.0), dvec3(30.0, 0.0, -20.0));
    let wall = [-1, 0].map(|x| TileKey { x, z: -1 });
    wall.iter().for_each(|&key| space.remove(key));
    assert_eq!(space.is_open(from), None);
    let early = space.flight(from, to).unwrap();
    assert_eq!((early.points.len(), early.partial), (2, false));
    assert_eq!(early.lacks, wall, "nearest first");
    // One of them is there: what it lacks is the other.
    space.insert(wall[1], tile(&grid, wall[1], &solids));
    let next = space.flight(from, to).unwrap();
    assert!(next.points.len() > 2 && next.lacks == [wall[0]], "{next:?}");
    space.insert(wall[0], tile(&grid, wall[0], &solids));
    let whole = space.flight(from, to).unwrap();
    assert!(whole.lacks.is_empty() && !whole.partial);
    // The wall is taken down.
    (wall.iter()).for_each(|&key| space.insert(key, tile(&grid, key, &[])));
    assert_eq!(space.flight(from, to).unwrap().points, [from, to]);
}

#[test]
fn the_sky_is_free() {
    let ground = wall(dvec3(0.0, -10.0, 0.0), Vec3::new(100.0, 10.0, 100.0));
    let space = space(&[ground], 3);
    let key = TileKey { x: 0, z: 0 };
    let tile = space.tile(key).unwrap();
    assert_eq!(tile.boxes(), 2, "over the ground, and under it");
    assert!(tile.size() < 1024, "{} bytes", tile.size());
    let far = space.flight(dvec3(-90.0, 3.0, 5.0), dvec3(90.0, 400.0, 0.0));
    assert_eq!(far.unwrap().looked_at, 0);
}

#[test]
fn a_swimmer_stays_under_the_surface_and_over_the_floor() {
    let grid = open::grid(BODY.0, BODY.1, None);
    // A lake of 20 m around the origin, 10 m deep, with a reef up to 1 m under
    // the surface.
    let floor = wall(dvec3(0.0, -15.0, 0.0), Vec3::new(90.0, 5.0, 90.0));
    let shore =
        [-1.0, 1.0].map(|side| wall(dvec3(side * 40.0, -5.0, 0.0), Vec3::new(20.0, 6.0, 90.0)));
    let reef = wall(dvec3(0.0, -6.0, -45.0), Vec3::new(2.0, 5.0, 50.0));
    let solids: Vec<Solid> = [floor, reef].into_iter().chain(shore).collect();
    let depths = |points: &[DVec3], depths: &mut [Option<f64>]| {
        for (at, depth) in points.iter().zip(depths) {
            *depth = (at.x.abs() < 20.0 && at.y > -11.0).then_some(-at.y);
        }
    };
    let mut space = OpenSpace::new(grid);
    for (x, z) in (-2..2).flat_map(|z| (-2..2).map(move |x| (x, z))) {
        let key = TileKey { x, z };
        let tile = OpenTile::new(&grid, key, &solids, None, Some(&depths));
        space.insert(key, Arc::new(tile));
    }
    let open = |x: f64, y: f64, z: f64| space.is_open(dvec3(x, y, z)).unwrap();
    assert!(open(-10.0, -5.0, 0.0) && open(-10.0, -0.75, 0.0) && open(-10.0, -9.25, 0.0));
    assert!(!open(-10.0, -0.2, 0.0), "it would stick out");
    assert!(
        !open(-10.0, 3.0, 0.0) && !open(30.0, 2.0, 0.0),
        "in the air"
    );
    assert!(!open(-10.0, -9.7, 0.0), "in the floor");
    // Over the reef it does not fit, so it goes round its end.
    let flight = space.flight(dvec3(-10.0, -5.0, -20.0), dvec3(10.0, -5.0, -20.0));
    let flight = flight.unwrap();
    assert!(!flight.partial && flight.length > 50.0, "{flight:?}");
    // A goal on the shore is swum to as near as it gets.
    assert_eq!(
        space.flight(dvec3(-10.0, -5.0, 0.0), dvec3(35.0, 1.5, 0.0)),
        Err(NoFlight::GoalShut)
    );
    let near = space.nearest(dvec3(-10.0, 0.5, 0.0), 3.0).unwrap();
    assert!((-1.0..=-0.5).contains(&near.y), "{near}");
}

#[test]
fn ground_told_in_columns_is_as_solid() {
    let grid = open::grid(BODY.0, BODY.1, None);
    let mut space = OpenSpace::new(grid);
    let hill = |x: f64, z: f64| 6.0 * (x * 0.1).sin() + 5.0 * (z * 0.13).cos();
    for (x, z) in (-2..2).flat_map(|z| (-2..2).map(move |x| (x, z))) {
        let key = TileKey { x, z };
        let (low, cell, side) = columns::wanted(&grid, key);
        let mut ground = Columns::default();
        for (x, z) in (0..side).flat_map(|z| (0..side).map(move |x| (x, z))) {
            let [x, z] =
                [(x, low[0]), (z, low[1])].map(|(n, low)| low + (f64::from(n) + 0.5) * cell);
            // With a tunnel along x.
            let open: &[[f64; 2]] = if (z - 3.0).abs() < 2.0 {
                &[[-20.0, -16.0], [hill(x, z), f64::INFINITY]]
            } else {
                &[[hill(x, z), f64::INFINITY]]
            };
            ground.push(&grid, open);
        }
        let tile = OpenTile::new(&grid, key, &[], Some(&ground), None);
        space.insert(key, Arc::new(tile));
    }
    let through = space.flight(dvec3(-50.0, -18.0, 3.0), dvec3(50.0, -18.0, 3.0));
    assert_eq!(through.unwrap().points.len(), 2);
    let over = space
        .flight(dvec3(-50.0, 8.0, -20.0), dvec3(50.0, 8.0, 25.0))
        .unwrap();
    for pair in over.points.windows(2) {
        for step in 0..=400 {
            let at = pair[0].lerp(pair[1], f64::from(step) / 400.0);
            // Half its height over the ground, but for what a column hides.
            assert!(at.y > hill(at.x, at.z) + 0.2, "{at}");
        }
    }
}

/// Every tile of a small moon, with walls on it.
fn moon(radius: f64, solids: &[Solid]) -> OpenSpace {
    let grid = open::grid(BODY.0, BODY.1, Some(radius));
    let ground = {
        let (_, _, side) = columns::wanted(&grid, TileKey::default());
        let mut ground = Columns::default();
        (0..side * side).for_each(|_| ground.push(&grid, &[[0.0, f64::INFINITY]]));
        ground
    };
    let mut space = OpenSpace::new(grid);
    for key in grid.all() {
        let near = |solid: &&Solid| {
            let (low, high) = solid.bounds().unwrap();
            grid.is_near(
                key,
                (low + high) * 0.5,
                low.distance(high) + build::margin(&grid),
            )
        };
        let near = solids.iter().filter(near);
        let tile = OpenTile::new(&grid, key, near, Some(&ground), None);
        space.insert(key, Arc::new(tile));
    }
    space
}

#[test]
fn round_a_moon_it_flies_level_and_over_the_edges_of_its_maps() {
    let radius = 60.0;
    let space = moon(radius, &[]);
    for n in 0..60 {
        let [from, to] = [n * 2, n * 2 + 1]
            .map(|n| places(n, DVec3::ONE).normalize() * (radius + 1.0 + noise(n + 900) * 8.0));
        let flight = space.flight(from, to).unwrap();
        assert_eq!(flight.points, [from, to], "nothing is in the way");
        let around = space.grid().distance(from, to);
        assert!((flight.length - around).abs() < 1e-9);
        for step in 0..=100 {
            let at = space.grid().between(from, to, f64::from(step) / 100.0);
            let height = at.length() - radius;
            assert!((0.99..9.01).contains(&height), "{height}");
            assert_eq!(space.is_open(at), Some(true));
        }
    }
}

#[test]
fn round_a_moon_it_goes_past_walls_on_any_map() {
    let radius: f64 = 60.0;
    // Walls 24 m wide and 30 high, across the way from each side to the next.
    for (n, axis) in [DVec3::X, DVec3::Y, DVec3::Z, DVec3::ONE.normalize()]
        .into_iter()
        .enumerate()
    {
        let start = axis.any_orthonormal_vector();
        let on = |angle: f64, up: f64| DQuat::from_axis_angle(axis, angle) * start * (radius + up);
        let walls: Vec<(DVec3, Vec3, DQuat)> = (0..4)
            .map(|k| {
                let angle = 0.7 + f64::from(k) * std::f64::consts::FRAC_PI_2;
                let up = on(angle, 0.0).normalize();
                // Its x along the way, its y up, its z across.
                let turn = glam::DMat3::from_cols(axis.cross(up), up, axis.cross(up).cross(up));
                (
                    on(angle, 0.0),
                    Vec3::new(0.5, 30.0, 12.0),
                    DQuat::from_mat3(&turn),
                )
            })
            .collect();
        let solids: Vec<Solid> = (walls.iter())
            .map(|&(at, half, turn)| block(at, half, turn))
            .collect();
        let space = moon(radius, &solids);
        for from in [0.0, 1.9, 3.6] {
            let (from, to) = (on(from, 3.0), on(from + 1.4, 3.0));
            let flight = space.flight(from, to).unwrap();
            assert!(!flight.partial, "axis {n}: {flight:?}");
            let straight = space.grid().distance(from, to);
            let longer = flight.length / straight;
            assert!(
                (1.0..1.25).contains(&longer),
                "axis {n}: {longer} times as far"
            );
            for pair in flight.points.windows(2) {
                for step in 0..=300 {
                    let at = space
                        .grid()
                        .between(pair[0], pair[1], f64::from(step) / 300.0);
                    for (middle, half, turn) in &walls {
                        let off = (turn.inverse() * (at - middle)).abs() - half.as_dvec3();
                        assert!(off.max_element() > 0.4, "axis {n}: {at} is at {off}");
                    }
                }
            }
        }
    }
}
