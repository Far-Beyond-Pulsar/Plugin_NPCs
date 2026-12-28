//! Levels built, joined, searched and saved.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{DVec2, DVec3, Vec3};
use npcs_nav::build::{self, Area, AreaKind, Solid};
use npcs_nav::columns;
use npcs_nav::file::{self, Built, BuiltTile, FileError, Reader};
use npcs_nav::mesh::Crossing;
use npcs_nav::path::Costs;
use npcs_nav::{Body, Columns, Grid, Navmesh, Path, PathProblem, Search, TileKey, Ways};

fn at(x: f64, y: f64, z: f64) -> DVec3 {
    DVec3::new(x, y, z)
}

fn cube(low: DVec3, high: DVec3) -> Solid {
    let size = (high - low).as_vec3();
    let vertices = (0..8)
        .map(|i| {
            Vec3::new(
                if i & 1 > 0 { size.x } else { 0.0 },
                if i & 2 > 0 { size.y } else { 0.0 },
                if i & 4 > 0 { size.z } else { 0.0 },
            )
        })
        .collect();
    let sides: [[u32; 4]; 6] = [
        [2, 6, 7, 3],
        [0, 1, 5, 4],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    Solid {
        origin: low,
        vertices,
        triangles: sides
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect(),
        filled: true,
    }
}

struct Level {
    body: Body,
    solids: Vec<Solid>,
    areas: Vec<Area>,
    offset: DVec3,
}

impl Level {
    /// A floor from the corner to `x`, `z`, and boxes on it.
    fn new(x: f64, z: f64, boxes: &[(DVec3, DVec3)]) -> Self {
        let mut solids = vec![cube(at(0.0, -1.0, 0.0), at(x, 0.0, z))];
        solids.extend(boxes.iter().map(|(low, high)| cube(*low, *high)));
        Self {
            body: Body::default(),
            solids,
            areas: Vec::new(),
            offset: DVec3::ZERO,
        }
    }

    fn grid(&self) -> Grid {
        Grid::of(&self.body, 1.0)
    }

    fn keys(&self) -> Vec<TileKey> {
        let (low, high) = self.solids[0].bounds().unwrap();
        build::tiles_touching(&self.grid(), low, high).collect()
    }

    fn mesh(&self) -> Navmesh {
        self.mesh_costing(Costs::default())
    }

    fn mesh_costing(&self, costs: Costs) -> Navmesh {
        let mut mesh = Navmesh::new(self.grid(), costs);
        for key in self.keys() {
            let tile = build::tile(
                &self.body,
                &self.grid(),
                key,
                &self.solids,
                None,
                &self.areas,
                &[],
            )
            .unwrap();
            mesh.set_tile(key, tile.map(Arc::new));
        }
        mesh
    }
}

fn search(mesh: &Navmesh, from: DVec3, to: DVec3) -> Result<Path, PathProblem> {
    Search::new(mesh, from, to, 0.5, 1.0)?.finish(mesh)
}

/// No part of the walk comes closer to `boxes` than a cell short of the radius.
fn clear_of(path: &Path, boxes: &[(DVec3, DVec3)], distance: f64) {
    for pair in path.points.windows(2) {
        for i in 0..=100 {
            let p = pair[0].point.lerp(pair[1].point, f64::from(i) / 100.0);
            for (low, high) in boxes {
                let away = DVec2::new(p.x, p.z).distance(DVec2::new(
                    p.x.clamp(low.x, high.x),
                    p.z.clamp(low.z, high.z),
                ));
                assert!(away > distance, "{p} is {away} from {low}..{high}");
            }
        }
    }
}

#[test]
fn open_ground_is_a_straight_line_across_tiles() {
    let mesh = Level::new(40.0, 30.0, &[]).mesh();
    let path = search(&mesh, at(2.0, 0.0, 2.0), at(38.0, 0.0, 27.0)).unwrap();
    assert!(!path.partial);
    assert_eq!(path.points.len(), 2, "{path:?}");
    assert!((path.length - 36.0f64.hypot(25.0)).abs() < 0.1);
}

#[test]
fn a_wall_is_walked_around_at_a_bodys_width() {
    let walls = [(at(18.0, 0.0, 0.0), at(19.0, 3.0, 25.0))];
    let mesh = Level::new(40.0, 30.0, &walls).mesh();
    let path = search(&mesh, at(5.0, 0.0, 5.0), at(35.0, 0.0, 5.0)).unwrap();
    assert!(!path.partial);
    clear_of(&path, &walls, 0.29);
    // Around the far corners, no further than the grid's coarseness.
    let ideal = 2.0 * 13.0f64.hypot(20.45) + 1.0;
    assert!(
        path.length > ideal - 1.0 && path.length < ideal * 1.05,
        "{} for {ideal}",
        path.length
    );
}

#[test]
fn stairs_lead_up_and_a_ledge_does_not() {
    let mut level = Level::new(30.0, 20.0, &[(at(10.0, 2.8, 5.0), at(16.0, 3.0, 11.0))]);
    let up = at(13.0, 3.0, 8.0);
    let path = search(&level.mesh(), at(2.0, 0.0, 2.0), up).unwrap();
    assert!(path.partial, "nothing leads up yet");
    for i in 0..15 {
        let i = f64::from(i);
        level.solids.push(cube(
            at(16.0 + (14.0 - i) * 0.3, 0.0, 6.0),
            at(16.3 + (14.0 - i) * 0.3, 0.2 * (i + 1.0), 9.0),
        ));
    }
    let mesh = level.mesh();
    let path = search(&mesh, at(2.0, 0.0, 2.0), up).unwrap();
    assert!(!path.partial, "{path:?}");
    assert!((path.points.last().unwrap().point.y - 3.0).abs() < 0.2);
    // And the floor under the platform is another place.
    let below = search(&mesh, at(2.0, 0.0, 2.0), at(13.0, 0.0, 8.0)).unwrap();
    assert!(!below.partial && below.length < path.length);
}

#[test]
fn a_dear_ground_is_walked_around_and_a_forbidden_one_never_entered() {
    let mut level = Level::new(40.0, 20.0, &[]);
    let mud = |low: DVec2, high: DVec2| Area {
        outline: vec![
            low,
            DVec2::new(high.x, low.y),
            high,
            DVec2::new(low.x, high.y),
        ],
        low: -1.0,
        high: 1.0,
        kind: AreaKind::Ground(1),
    };
    level
        .areas
        .push(mud(DVec2::new(15.0, 0.0), DVec2::new(25.0, 14.0)));
    let go = |cost: f32| {
        let mesh = level.mesh_costing(Costs(vec![1.0, cost]));
        search(&mesh, at(5.0, 0.0, 5.0), at(35.0, 0.0, 5.0)).unwrap()
    };
    assert!((go(1.0).length - 30.0).abs() < 0.2);
    assert!(
        (go(1.1).length - 30.0).abs() < 0.2,
        "a little dearer is not worth the way round"
    );
    let round = go(f32::INFINITY);
    assert!(!round.partial && round.length > 33.0, "{round:?}");
    clear_of(&round, &[(at(15.2, 0.0, 0.0), at(24.8, 0.0, 13.8))], 0.0);
    assert!((go(4.0).length - round.length).abs() < 1.0);
}

#[test]
fn a_crossing_bridges_a_gap_one_way() {
    let mut level = Level::new(12.0, 20.0, &[]);
    level
        .solids
        .push(cube(at(15.0, -1.0, 0.0), at(27.0, 0.0, 20.0)));
    let mut mesh = Navmesh::new(level.grid(), Costs::default());
    for x in 0..3 {
        for z in 0..3 {
            let key = TileKey { x, z };
            mesh.set_tile(
                key,
                build::tile(
                    &level.body,
                    &level.grid(),
                    key,
                    &level.solids,
                    None,
                    &[],
                    &[],
                )
                .unwrap()
                .map(Arc::new),
            );
        }
    }
    let (left, right) = (at(3.0, 0.0, 3.0), at(24.0, 0.0, 3.0));
    assert!(search(&mesh, left, right).unwrap().partial);
    mesh.set_crossings(vec![Crossing {
        id: 7,
        from: at(11.4, 0.0, 10.0),
        to: at(15.6, 0.0, 10.0),
        both_ways: false,
        cost: 5.0,
    }]);
    let path = search(&mesh, left, right).unwrap();
    assert!(!path.partial);
    let jump = path
        .points
        .iter()
        .position(|p| p.crossing == Some(7))
        .unwrap();
    assert!(
        (path.points[jump].point.x - 11.4).abs() < 0.3
            && (path.points[jump + 1].point.x - 15.6).abs() < 0.3
    );
    assert!(search(&mesh, right, left).unwrap().partial, "one way");
    // A tile that is built again keeps its crossing.
    let key = TileKey::at(&level.grid(), at(11.4, 0.0, 10.0));
    let tile = mesh.tile(key).cloned();
    mesh.set_tile(key, tile);
    assert!(!search(&mesh, left, right).unwrap().partial);
}

#[test]
fn a_moved_block_closes_a_doorway_and_opens_it_again() {
    let walls = [
        (at(18.0, 0.0, 0.0), at(19.0, 3.0, 13.0)),
        (at(18.0, 0.0, 16.0), at(19.0, 3.0, 30.0)),
    ];
    let level = Level::new(40.0, 30.0, &walls);
    let (mut mesh, grid) = (level.mesh(), level.grid());
    let (from, to) = (at(5.0, 0.0, 14.0), at(35.0, 0.0, 14.0));
    assert!(!search(&mesh, from, to).unwrap().partial);
    let door = Area {
        outline: vec![
            DVec2::new(18.2, 12.9),
            DVec2::new(18.8, 12.9),
            DVec2::new(18.8, 16.1),
            DVec2::new(18.2, 16.1),
        ],
        low: 0.0,
        high: 2.0,
        kind: AreaKind::Blocked,
    };
    let touched: Vec<_> =
        build::tiles_touching(&grid, at(18.2, 0.0, 12.9), at(18.8, 2.0, 16.1)).collect();
    let base: HashMap<TileKey, _> = mesh
        .tiles()
        .map(|(key, tile)| (key, tile.clone()))
        .collect();
    let whole = |key| base.get(&key).map(|tile| &**tile);
    for key in &touched {
        mesh.set_tile(
            *key,
            build::cut(&grid, *key, whole, std::slice::from_ref(&door))
                .unwrap()
                .map(Arc::new),
        );
    }
    assert!(search(&mesh, from, to).unwrap().partial, "the door is shut");
    for key in &touched {
        mesh.set_tile(
            *key,
            build::cut(&grid, *key, whole, &[]).unwrap().map(Arc::new),
        );
    }
    let open = search(&mesh, from, to).unwrap();
    assert!(!open.partial);
    clear_of(&open, &walls, 0.1);
}

#[test]
fn far_from_the_origin_is_the_same() {
    let walls = [(at(18.0, 0.0, 0.0), at(19.0, 3.0, 25.0))];
    let near = Level::new(40.0, 30.0, &walls);
    let grid = near.grid();
    // A whole number of tiles away, about 4000 km.
    let away = DVec3::new(
        grid.tile_size() * 450_000.0,
        0.0,
        grid.tile_size() * -450_000.0,
    );
    let mut far = Level::new(40.0, 30.0, &walls);
    far.offset = away;
    far.solids.iter_mut().for_each(|solid| solid.origin += away);
    let there = search(
        &far.mesh(),
        away + at(5.0, 0.0, 5.0),
        away + at(35.0, 0.0, 5.0),
    )
    .unwrap();
    let here = search(&near.mesh(), at(5.0, 0.0, 5.0), at(35.0, 0.0, 5.0)).unwrap();
    assert_eq!(here.points.len(), there.points.len());
    assert!((here.length - there.length).abs() < 0.01);
}

#[test]
fn problems_say_which_end() {
    let mesh = Level::new(20.0, 20.0, &[]).mesh();
    assert_eq!(
        search(&mesh, at(-9.0, 0.0, 5.0), at(5.0, 0.0, 5.0)),
        Err(PathProblem::StartOffMesh)
    );
    assert_eq!(
        search(&mesh, at(5.0, 0.0, 5.0), at(5.0, 9.0, 5.0)),
        Err(PathProblem::GoalOffMesh)
    );
}

#[test]
fn a_file_gives_back_what_was_built_and_survives_damage() {
    let level = Level::new(30.0, 20.0, &[(at(5.0, 0.0, 5.0), at(8.0, 2.0, 9.0))]);
    let tiles: Vec<BuiltTile> = level
        .keys()
        .into_iter()
        .map(|key| BuiltTile {
            key,
            stamp: 9,
            tile: build::tile(
                &level.body,
                &level.grid(),
                key,
                &level.solids,
                None,
                &[],
                &[],
            )
            .unwrap(),
        })
        .collect();
    let built = vec![Built {
        name: "Person".into(),
        body: level.body,
        detail: 1.0,
        tiles,
    }];
    let bytes = file::write(&built);
    let reader = Reader::open(&bytes).unwrap();
    assert_eq!(reader.bodies().next(), Some(("Person", level.body, 1.0)));
    for (i, tile) in built[0].tiles.iter().enumerate() {
        assert_eq!(reader.tiles(0).nth(i), Some((tile.key, 9)));
        assert_eq!(reader.tile(0, i).unwrap(), tile.tile);
    }
    assert_eq!(Reader::open(b"PNGx").err(), Some(FileError::NotANavmesh));
    // Any byte wrong, or the end missing: an error or a sound tile, no panic.
    for i in (0..bytes.len()).step_by(7) {
        let mut damaged = bytes.clone();
        damaged[i] ^= 0xa5;
        for bytes in [&damaged[..], &bytes[..i]] {
            if let Ok(reader) = Reader::open(bytes) {
                for tile in 0..reader.tiles(0).count().min(built[0].tiles.len()) {
                    if let Ok(Some(tile)) = reader.tile(0, tile) {
                        assert!(tile.is_sound());
                    }
                }
            }
        }
    }
}

/// Random boxes: every path found must be walkable, and whoever is
/// connected one way is connected back.
#[test]
fn random_levels_give_clear_paths_both_ways() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = |low: f64, high: f64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        low + (high - low) * ((seed >> 11) as f64 / (1u64 << 53) as f64)
    };
    let mut found = 0;
    for _ in 0..12 {
        let boxes: Vec<_> = (0..45)
            .map(|_| {
                let low = at(random(0.0, 38.0), 0.0, random(0.0, 38.0));
                (low, low + at(random(0.3, 7.0), 3.0, random(0.3, 7.0)))
            })
            .collect();
        let mesh = Level::new(40.0, 40.0, &boxes).mesh();
        for _ in 0..25 {
            let (from, to) = (
                at(random(0.5, 39.5), 0.0, random(0.5, 39.5)),
                at(random(0.5, 39.5), 0.0, random(0.5, 39.5)),
            );
            let (Ok(there), Ok(back)) = (search(&mesh, from, to), search(&mesh, to, from)) else {
                continue;
            };
            assert_eq!(there.partial, back.partial, "{from} {to}");
            clear_of(&there, &boxes, 0.2);
            if !there.partial {
                found += 1;
                let straight = there.points[0]
                    .point
                    .distance(there.points.last().unwrap().point);
                assert!(there.length >= straight - 0.01);
                assert!(
                    (there.length - back.length).abs() < 0.35 * there.length + 0.5,
                    "{} {}",
                    there.length,
                    back.length
                );
            }
        }
    }
    assert!(found > 50, "only {found} paths");
}

#[test]
fn only_the_ground_inside_the_boxes_is_walkable() {
    let level = Level::new(40.0, 20.0, &[]);
    let boxes = [
        (at(-1.0, -1.0, -1.0), at(12.0, 3.0, 30.0)),
        (at(11.0, -1.0, -1.0), at(20.0, 3.0, 10.0)),
    ];
    let mut mesh = Navmesh::new(level.grid(), Costs::default());
    for key in level.keys() {
        let tile = build::tile(
            &level.body,
            &level.grid(),
            key,
            &level.solids,
            None,
            &[],
            &boxes,
        )
        .unwrap();
        mesh.set_tile(key, tile.map(Arc::new));
    }
    assert!(
        !search(&mesh, at(3.0, 0.0, 15.0), at(18.0, 0.0, 5.0))
            .unwrap()
            .partial
    );
    assert_eq!(
        search(&mesh, at(3.0, 0.0, 15.0), at(18.0, 0.0, 15.0)),
        Err(PathProblem::GoalOffMesh)
    );
}

#[test]
fn a_move_stays_on_the_ground_and_slides_along_its_rim() {
    let wall = [(at(10.0, 0.0, 0.0), at(10.5, 3.0, 14.0))];
    let mesh = Level::new(20.0, 20.0, &wall).mesh();
    let here = mesh.nearest(at(5.0, 0.0, 5.0), 1.0, 1.0).unwrap();
    let open = mesh.walk(here, at(8.0, 0.0, 17.0));
    assert!(
        !open.blocked && open.place.point.distance(at(8.0, 0.0, 17.0)) < 0.2,
        "{open:?}"
    );
    // Into the wall at an angle: along it.
    let along = mesh.walk(here, at(15.0, 0.0, 9.0));
    assert!(
        along.blocked && (9.3..9.7).contains(&along.place.point.x) && along.place.point.z > 6.5,
        "{along:?}"
    );
    assert!(!mesh.is_straight(here, at(15.0, 0.0, 9.0), 100.0));
    assert!(mesh.is_straight(here, at(5.0, 0.0, 17.0), 100.0));
    // Many short moves end where one long one does, and never off the mesh.
    let mut one = here;
    for _ in 0..200 {
        one = mesh
            .walk(one, one.point + DVec3::new(0.05, 0.0, 0.04))
            .place;
        assert!(mesh.nearest(one.point, 0.01, 0.5).is_some(), "{one:?}");
    }
    assert!(
        (9.3..9.7).contains(&one.point.x) && one.point.z > 12.0,
        "{one:?}"
    );
}

/// Two crowds of 25 swap sides through one doorway.
#[test]
fn the_rim_is_found_over_the_borders_of_tiles_and_polygons() {
    let mesh = Level::new(40.0, 40.0, &[(at(20.0, 0.0, 20.0), at(22.0, 3.0, 22.0))]).mesh();
    let from = |x: f64, z: f64| {
        let place = mesh.nearest(at(x, 0.0, z), 0.5, 1.0).unwrap();
        mesh.rim(place, 3.0)
    };
    // The ground ends a radius before the wall, give or take a cell.
    let west = from(18.0, 21.0).unwrap();
    assert!((west.x + 1.65).abs() < 0.25 && west.y.abs() < 0.1, "{west}");
    let edge = from(30.0, 2.0).unwrap();
    assert!((edge.y - 1.65).abs() < 0.25 && edge.x.abs() < 0.1, "{edge}");
    assert_eq!(from(10.0, 10.0), None);
}

#[test]
fn fifty_cross_in_a_doorway_without_jamming() {
    use npcs_nav::Place;
    use npcs_nav::avoid::Mover;
    use npcs_nav::crowd::{Ask, Crowd, One, Steered};
    use npcs_nav::walk::{Onward, Route, WALL};
    let door = 2.4;
    let walls = [
        (at(14.75, 0.0, 0.0), at(15.25, 3.0, 10.0 - door / 2.0)),
        (at(14.75, 0.0, 10.0 + door / 2.0), at(15.25, 3.0, 20.0)),
    ];
    let mesh = Level::new(30.0, 20.0, &walls).mesh();
    let flat = |p: DVec3| DVec2::new(p.x, p.z);
    let (frame, speed, radius) = (0.05, 1.6, 0.35);
    struct Walker {
        place: npcs_nav::Place,
        route: Route,
        goal: DVec3,
        velocity: DVec2,
        slow: f64,
        there: bool,
    }
    let mut all: Vec<Walker> = (0..50)
        .map(|i| {
            let (row, column) = (f64::from(i % 25 / 5), f64::from(i % 5));
            let spot = |left: bool| {
                at(
                    if left {
                        3.0 + column * 1.6
                    } else {
                        27.0 - column * 1.6
                    },
                    0.0,
                    5.0 + row * 2.5,
                )
            };
            let (from, goal) = (spot(i < 25), spot(i >= 25));
            let place = mesh.nearest(from, 1.0, 1.0).unwrap();
            let route = Route::new(search(&mesh, from, goal).unwrap());
            Walker {
                place,
                route,
                goal,
                velocity: DVec2::ZERO,
                slow: 0.0,
                there: false,
            }
        })
        .collect();
    let mut took = None;
    let mut closest = f64::MAX;
    let mut inside = 0;
    for step in 0..2400 {
        let seen = |one: &Walker| One {
            mover: Mover {
                position: flat(one.place.point),
                velocity: one.velocity,
                radius,
                gives_way: true,
            },
            floor: one.place.point.y,
            height: 1.8,
        };
        let crowd = Crowd::new(all.iter().map(seen).collect());
        let mut asks = Vec::new();
        for (i, one) in all.iter_mut().enumerate() {
            if one.route.is_lost() {
                one.route = Route::new(search(&mesh, one.place.point, one.goal).unwrap());
            }
            let wanted = match one.route.onward(&mesh, one.place, 0.3) {
                Onward::Walk { to, .. } => (flat(to - one.place.point)).normalize_or_zero() * speed,
                _ => {
                    one.there = true;
                    DVec2::ZERO
                }
            };
            asks.push(Ask {
                who: i,
                near: crowd.near(i, speed),
                wanted,
                speed,
                slow: one.slow,
                hold: frame,
            });
        }
        let wall = |ask: &Ask| {
            let from = mesh.rim(all[ask.who].place, WALL)?;
            Some(from + from.normalize_or_zero() * radius)
        };
        let mut chosen = vec![Steered::default(); all.len()];
        crowd.steer(&asks, wall, &mut chosen);
        for ((one, chosen), ask) in all.iter_mut().zip(chosen).zip(asks) {
            let walk = |from: Place, way: DVec2| {
                let to = from.point + DVec3::new(way.x, 0.0, way.y) * frame;
                mesh.walk(from, to).place
            };
            let start = one.place.point;
            let pushed = walk(one.place, chosen.shove);
            one.place = walk(pushed, chosen.velocity);
            one.velocity = flat(one.place.point - pushed.point) / frame;
            let went = flat(one.place.point - start) / frame;
            one.slow = npcs_nav::avoid::patience(one.slow, went, ask.wanted, frame);
        }
        for i in 0..all.len() {
            for j in 0..i {
                let away = all[i].place.point.distance(all[j].place.point);
                closest = closest.min(away);
                inside += usize::from(away < radius);
            }
        }
        if all.iter().all(|one| one.there) {
            took = Some(f64::from(step) * frame);
            break;
        }
    }
    let there = all.iter().filter(|one| one.there).count();
    println!("{there} there, took {took:?} s, closest {closest:.2} m");
    assert!(
        took.is_some_and(|seconds| seconds < 45.0),
        "{there} of 50 there: {took:?}"
    );
    // Squeezed in the door two may overlap for a moment, seldom and not for long.
    assert!(
        closest > radius * 0.6,
        "walked through each other: {closest} m"
    );
    let looks = took.unwrap_or_default() / frame * all.len() as f64;
    assert!((inside as f64) < looks * 0.01, "{inside} of {looks}");
}

#[test]
fn without_a_way_the_path_ends_as_near_as_the_ground_leads() {
    // Cut in two by a wall from side to side.
    let mesh = Level::new(40.0, 30.0, &[(at(18.0, 0.0, 0.0), at(19.0, 3.0, 30.0))]).mesh();
    let path = search(&mesh, at(3.0, 0.0, 4.0), at(35.0, 0.0, 22.0)).unwrap();
    let end = path.points.last().unwrap().point;
    assert!(
        path.partial && end.x > 17.0 && (end.z - 22.0).abs() < 0.5,
        "{end}"
    );
}

/// The open spaces over a point of the ground, lowest first.
type Open<'a> = &'a dyn Fn(f64, f64) -> Vec<[f64; 2]>;

const SKY: f64 = f64::INFINITY;

/// Layers as thick as a voxel terrain's: 10 cm.
fn layered(height: f64) -> f64 {
    (height * 10.0).round() / 10.0
}

/// 30 m a side of ground told in columns, with boxes on it.
fn told(open: Open, boxes: &[(DVec3, DVec3)]) -> Navmesh {
    let (body, solids) = (
        Body::default(),
        boxes.iter().map(|(low, high)| cube(*low, *high)),
    );
    let (grid, solids) = (Grid::of(&body, 1.0), solids.collect::<Vec<_>>());
    let mut mesh = Navmesh::new(grid, Costs::default());
    let within = [(at(0.0, -50.0, 0.0), at(30.0, 50.0, 30.0))];
    for key in build::tiles_touching(&grid, within[0].0, within[0].1) {
        let ([x, z], cell, side) = columns::wanted(&grid, key);
        let mut ground = Columns::default();
        for (i, j) in (0..side).flat_map(|j| (0..side).map(move |i| (i, j))) {
            let middle = |low: f64, n: u32| low + (f64::from(n) + 0.5) * cell;
            ground.push(&grid, &open(middle(x, i), middle(z, j)));
        }
        let tile = build::tile(&body, &grid, key, &solids, Some(&ground), &[], &within).unwrap();
        mesh.set_tile(key, tile.map(Arc::new));
    }
    mesh
}

const WEST: DVec3 = DVec3::new(3.0, 0.0, 15.0);
const EAST: DVec3 = DVec3::new(27.0, 0.0, 15.0);

#[test]
fn ground_told_in_columns_is_walked_like_a_floor() {
    let flat = told(&|_, _| vec![[0.0, SKY]], &[]);
    let path = search(&flat, WEST, EAST).unwrap();
    assert_eq!(path.points.len(), 2, "{path:?}");
    // It is where a pointer points at it.
    let down = flat.hit(at(9.0, 8.0, 20.0), at(0.0, -1.0, 0.5)).unwrap();
    assert!((down - 8.0).abs() < 0.15, "{down}");
    assert_eq!(flat.hit(at(9.0, 8.0, 20.0), at(0.0, 1.0, 0.0)), None);
    // On it, not over or under it, by less than a rise and a half.
    assert!(
        path.points.iter().all(|p| p.point.y.abs() < 0.15),
        "{path:?}"
    );

    // Boxes stand on it, as they do on a floor.
    let wall = [(at(14.5, -1.0, 5.0), at(15.5, 3.0, 30.0))];
    let floor = [
        vec![(at(0.0, -1.0, 0.0), at(30.0, 0.0, 30.0))],
        wall.to_vec(),
    ]
    .concat();
    let on_floor = search(&told(&|_, _| Vec::new(), &floor), WEST, EAST).unwrap();
    let on_ground = search(&told(&|_, _| vec![[0.0, SKY]], &wall), WEST, EAST).unwrap();
    clear_of(&on_ground, &wall, 0.3);
    assert!((on_floor.length - on_ground.length).abs() < 0.3);
}

#[test]
fn a_crater_is_walked_around_and_a_hollow_through() {
    // A ball of 3 m dug out, and one so large that only its cap is.
    let dug = |radius: f64, depth: f64| {
        move |x: f64, z: f64| {
            let aside = (x - 15.0).hypot(z - 15.0);
            let under = (radius * radius - aside * aside).max(0.0).sqrt();
            vec![[layered((radius - depth - under).min(0.0)), SKY]]
        }
    };
    let crater = dug(3.0, 3.0);
    let path = search(&told(&crater, &[]), WEST, EAST).unwrap();
    assert!(!path.partial && path.points.len() > 2, "{path:?}");
    assert!((25.0..27.0).contains(&path.length), "{path:?}");
    for pair in path.points.windows(2) {
        for i in 0..=20 {
            let p = pair[0].point.lerp(pair[1].point, f64::from(i) / 20.0);
            assert!((p.x - 15.0).hypot(p.z - 15.0) > 3.0, "{p} is in the crater");
        }
    }
    let hollow = dug(20.0, 1.0);
    let path = search(&told(&hollow, &[]), WEST, EAST).unwrap();
    assert!((24.0..24.3).contains(&path.length), "{path:?}");
}

#[test]
fn layers_are_climbed_up_to_the_steepest_slope() {
    let hill = |degrees: f64| {
        move |x: f64, _: f64| {
            let up = (x - 12.0).clamp(0.0, 5.0) * degrees.to_radians().tan();
            vec![[layered(up), SKY]]
        }
    };
    let climbed = |degrees: f64| {
        let top = 5.0 * degrees.to_radians().tan();
        search(&told(&hill(degrees), &[]), WEST, EAST + at(0.0, top, 0.0))
            .is_ok_and(|path| !path.partial)
    };
    assert!([10.0, 30.0, 42.0].into_iter().all(climbed));
    assert!(![52.0, 60.0, 80.0].into_iter().any(climbed));
}

#[test]
fn a_tunnel_is_walked_through_and_over() {
    // A ridge 6 m high across the way, with a tunnel 3 m wide and 2.5 m high.
    let ridge = |x: f64, z: f64| {
        if (x - 15.0).abs() > 4.0 {
            vec![[0.0, SKY]]
        } else if (z - 20.0).abs() < 1.5 {
            vec![[0.0, 2.5], [6.0, SKY]]
        } else {
            vec![[6.0, SKY]]
        }
    };
    let mesh = told(&ridge, &[]);
    let path = search(&mesh, WEST, EAST).unwrap();
    assert!(!path.partial);
    let in_it = |p: &DVec3| (p.x - 15.0).abs() > 3.9 || (p.z - 20.0).abs() < 1.2;
    let along = path.points.windows(2).flat_map(|pair| {
        (0..=40).map(move |i| pair[0].point.lerp(pair[1].point, f64::from(i) / 40.0))
    });
    assert!(along.clone().all(|p| in_it(&p)), "{path:?}");
    // On top, over the tunnel, one side to the other.
    let over = search(&mesh, at(15.0, 6.0, 10.0), at(15.0, 6.0, 28.0)).unwrap();
    assert!(!over.partial && over.length < 18.5, "{over:?}");
}

/// Whether there is a way is known before it is looked for, whatever the
/// ground does.
#[test]
fn islands_are_known_as_the_ground_comes_and_goes() {
    // A gap across the level but for one bridge.
    let gap = |bridge: bool| {
        let mut level = Level::new(24.0, 58.0, &[]);
        level
            .solids
            .push(cube(at(34.0, -1.0, 0.0), at(58.0, 0.0, 58.0)));
        if bridge {
            level
                .solids
                .push(cube(at(20.0, -1.0, 40.0), at(38.0, 0.0, 44.0)));
        }
        level
    };
    let (open, shut) = (gap(true), gap(false));
    let keys: Vec<_> = (0..7)
        .flat_map(|z| (0..7).map(move |x| TileKey { x, z }))
        .collect();
    let tile = |level: &Level, key| {
        let everywhere = [(DVec3::splat(-1e3), DVec3::splat(1e3))];
        let tile = build::tile(
            &level.body,
            &level.grid(),
            key,
            &level.solids,
            None,
            &[],
            &everywhere,
        );
        tile.unwrap().map(Arc::new)
    };
    let mut mesh = Navmesh::new(open.grid(), Costs::default());
    let (from, to) = (at(4.0, 0.0, 4.0), at(54.0, 0.0, 10.0));
    // Polygons looked at until there is an answer, and the answer.
    let look = |mesh: &Navmesh| {
        let mut search = Search::new(mesh, from, to, 0.5, 1.0).unwrap();
        (1..)
            .find_map(|looked| Some((looked, search.step(mesh, 1)?.unwrap())))
            .unwrap()
    };
    for level in [&open, &shut, &open, &shut] {
        for &key in &keys {
            mesh.set_tile(key, tile(level, key));
        }
        let (_, flooded) = look(&mesh);
        mesh.settle();
        let (looked, path) = look(&mesh);
        assert_eq!(path.partial, std::ptr::eq(level, &shut));
        let ends = [&path, &flooded].map(|path| path.points.last().unwrap().point);
        assert!(ends[0].distance(ends[1]) < 0.01, "{ends:?}");
        assert!((path.length - flooded.length).abs() < 0.5);
        if path.partial {
            assert!(looked < 20, "{looked} polygons");
        }
    }

    // Closed with a crossing over it.
    let crossing = Crossing {
        id: 1,
        from: at(23.0, 0.0, 20.0),
        to: at(35.0, 0.0, 20.0),
        both_ways: false,
        cost: 1.0,
    };
    mesh.set_crossings(vec![crossing]);
    mesh.settle();
    assert!(!look(&mesh).1.partial);
    // The other way there is none, though the islands are one.
    let back = search(&mesh, to, from).unwrap();
    assert!(back.partial && back.points.last().unwrap().point.x > 33.0);
    mesh.set_crossings(Vec::new());
    mesh.settle();
    assert!(look(&mesh).1.partial);

    // Ground nobody walks on is no bridge.
    for &key in &keys {
        mesh.set_tile(key, tile(&open, key));
    }
    mesh.settle();
    assert!(!look(&mesh).1.partial);
    mesh.set_costs(&Costs(vec![f32::INFINITY]));
    mesh.settle();
    assert!(look(&mesh).1.length < 10.0);
    mesh.set_costs(&Costs::default());
    mesh.settle();
    assert!(!look(&mesh).1.partial);
}

/// The way is the same in whatever order the tiles came, and after some went
/// and came back.
#[test]
fn a_way_does_not_depend_on_how_the_tiles_came() {
    let walls = [
        (at(18.0, 0.0, 0.0), at(19.0, 3.0, 25.0)),
        (at(28.0, 0.0, 9.0), at(29.0, 3.0, 40.0)),
    ];
    let level = Level::new(45.0, 40.0, &walls);
    let first = level.mesh();
    let tiles: Vec<_> = first
        .tiles()
        .map(|(key, tile)| (key, tile.clone()))
        .collect();
    let ends = [
        (at(5.3, 0.0, 6.1), at(41.2, 0.0, 33.7)),
        (at(3.7, 0.0, 31.9), at(23.4, 0.0, 4.6)),
        (at(38.1, 0.0, 7.3), at(6.9, 0.0, 12.2)),
    ];
    let same = |mesh: &Navmesh| {
        for (from, to) in ends {
            let there = search(&first, from, to).unwrap();
            let path = search(mesh, from, to).unwrap();
            assert!(!path.partial);
            assert_eq!(path.points.len(), there.points.len(), "{path:?}");
            for (a, b) in path.points.iter().zip(&there.points) {
                assert!(a.point.distance(b.point) < 1e-6, "{path:?} {there:?}");
            }
        }
    };
    let mut mesh = Navmesh::new(level.grid(), Costs::default());
    // From the far end, and every other one first.
    let late = tiles.iter().rev().skip(1).step_by(2);
    for (key, tile) in tiles.iter().rev().step_by(2).chain(late) {
        mesh.set_tile(*key, Some(tile.clone()));
    }
    same(&mesh);
    for (key, tile) in &tiles {
        mesh.set_tile(*key, Some(tile.clone()));
    }
    same(&mesh);
    let some = || tiles.iter().step_by(3);
    some().for_each(|(key, _)| mesh.set_tile(*key, None));
    some().for_each(|(key, tile)| mesh.set_tile(*key, Some(tile.clone())));
    same(&mesh);
}

/// A search goes on while the ground changes, unless its own way does.
#[test]
fn a_search_goes_on_while_the_ground_changes() {
    use npcs_nav::walk::Route;
    let level = Level::new(90.0, 90.0, &[]);
    let mut mesh = level.mesh();
    let (from, to) = (at(4.0, 0.0, 5.0), at(85.0, 0.0, 5.0));
    let begin = |mesh: &Navmesh| {
        let mut search = Search::new(mesh, from, to, 0.5, 1.0).unwrap();
        assert!(search.step(mesh, 3).is_none());
        search
    };
    let again = |mesh: &mut Navmesh, key| {
        let tile = mesh.tile(key).cloned();
        mesh.set_tile(key, tile);
    };
    let search = begin(&mesh);
    again(&mut mesh, TileKey { x: 4, z: 8 });
    let route = Route::new(search.finish(&mesh).unwrap());
    assert!(!route.path.partial && !route.is_stale(&mesh));
    again(&mut mesh, TileKey { x: 4, z: 8 });
    assert!(!route.is_stale(&mesh), "far from its way");
    again(&mut mesh, TileKey { x: 4, z: 0 });
    assert!(route.is_stale(&mesh));
    for key in [TileKey { x: 0, z: 0 }, TileKey { x: 8, z: 0 }] {
        let search = begin(&mesh);
        again(&mut mesh, key);
        assert_eq!(search.finish(&mesh), Err(PathProblem::Changed));
    }
}

/// Those who go to one place join each other's ways, and none is much longer
/// for it.
#[test]
fn ways_to_one_place_are_shared() {
    let walls = [
        (at(20.0, 0.0, 0.0), at(21.0, 3.0, 60.0)),
        (at(45.0, 0.0, 25.0), at(46.0, 3.0, 90.0)),
    ];
    let mut mesh = Level::new(90.0, 90.0, &walls).mesh();
    let to = at(80.0, 0.0, 80.0);
    let mut ways = Ways::default();
    let share = |mesh: &Navmesh, ways: &mut Ways, from| {
        let mut search = Search::new(mesh, from, to, 0.5, 1.0).unwrap();
        let (looked, path) = (1..)
            .find_map(|looked| Some((looked, search.step_with(mesh, ways, 1)?)))
            .unwrap();
        if path.is_ok() {
            ways.add(&search);
        }
        path.map(|path| (looked, path))
    };
    let mut looked = Vec::new();
    for from in
        (0..8).flat_map(|z| (0..3).map(move |x| at(3.0 + f64::from(x), 0.0, 3.0 + f64::from(z))))
    {
        let (polygons, path) = share(&mesh, &mut ways, from).unwrap();
        looked.push(polygons);
        let alone = search(&mesh, from, to).unwrap();
        assert!(!path.partial && path.points.last() == alone.points.last());
        assert!(
            path.length < alone.length * 1.05,
            "{from}: {} m, alone {}",
            path.length,
            alone.length
        );
        assert!(path.over.iter().all(|&polygon| mesh.is_valid(polygon)));
    }
    let after: i32 = looked[1..].iter().sum();
    assert!(after < looked[0] * 4, "{looked:?}");

    // What joined ways that were let go of since is no way of its own.
    let from = at(3.0, 0.0, 12.0);
    let mut joined = Search::new(&mesh, from, to, 0.5, 1.0).unwrap();
    assert!(joined.step_with(&mesh, &ways, 1).is_some());
    let mut others = Ways::default();
    others.add(&joined);
    let (_, path) = share(&mesh, &mut others, from).unwrap();
    assert_eq!(path.points, search(&mesh, from, to).unwrap().points);

    // A shared way that is gone is not walked.
    let key = TileKey::at(mesh.grid(), at(63.0, 0.0, 52.0));
    let tile = mesh.tile(key).cloned();
    mesh.set_tile(key, None);
    mesh.set_tile(key, tile);
    let found = share(&mesh, &mut ways, at(4.0, 0.0, 4.0));
    assert_eq!(found, Err(PathProblem::Changed));
    assert!(share(&mesh, &mut Ways::default(), at(4.0, 0.0, 4.0)).is_ok());
}
