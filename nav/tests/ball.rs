//! Whole planets, walked all the way round.

use std::sync::Arc;

use glam::{DVec2, DVec3, Vec3};
use npcs_nav::avoid::{Mover, patience};
use npcs_nav::build::{self, Solid};
use npcs_nav::columns;
use npcs_nav::crowd::{Ask, Crowd, OnBall, One, Steered};
use npcs_nav::mesh::Crossing;
use npcs_nav::path::Costs;
use npcs_nav::walk::{Onward, Route, WALL};
use npcs_nav::{Body, Columns, Grid, Navmesh, Path, Place, Search, TileKey};

/// Ways out all over a ball, never twice the same.
fn way(n: usize) -> DVec3 {
    let n = n as f64 + 1.0;
    DVec3::new((n * 0.7).sin(), (n * 1.3).cos(), (n * 2.1).sin()).normalize()
}

/// A ball whose ground is as high as `height` says, looking out from the
/// middle, with `solids` on it.
struct Planet {
    grid: Grid,
    mesh: Navmesh,
}

impl Planet {
    fn new(radius: f64, height: impl Fn(DVec3) -> f64, solids: &[Solid]) -> Self {
        let body = Body::default();
        let grid = Grid::around(&body, 1.0, radius);
        let mut mesh = Navmesh::new(grid, Costs::default());
        for key in grid.all() {
            let ground = ground(&grid, key, &height);
            let tile = build::tile(&body, &grid, key, solids, Some(&ground), &[], &[]).unwrap();
            mesh.set_tile(key, tile.map(Arc::new));
        }
        mesh.settle();
        Self { grid, mesh }
    }

    fn search(&self, from: DVec3, to: DVec3) -> Path {
        let search = Search::new(&self.mesh, from, to, 1.0, 3.0).unwrap();
        search.finish(&self.mesh).unwrap()
    }

    fn place(&self, at: DVec3) -> Place {
        self.mesh.nearest(self.grid.to_map(at), 1.0, 3.0).unwrap()
    }

    fn radius(&self) -> f64 {
        self.grid.ball.unwrap().radius
    }

    /// Metres round the ball.
    fn around(&self, from: DVec3, to: DVec3) -> f64 {
        from.angle_between(to) * self.radius()
    }

    /// Follow a path in short steps, telling where one is. How far it was.
    fn follow(&self, path: Path, mut at_each: impl FnMut(DVec3)) -> f64 {
        const STEP: f64 = 0.1;
        let (end, longest) = (path.points.last().unwrap().point, path.length);
        let mut here = self.place(path.points[0].point);
        let mut route = Route::new(path);
        let (mut walked, mut steps) = (0.0, 0);
        loop {
            steps += 1;
            let at = self.grid.to_space(here.point);
            at_each(at);
            assert!(
                f64::from(steps) * STEP < longest * 1.3 + 3.0,
                "lost at {at} after {walked}, {} from the end",
                at.distance(end)
            );
            match route.onward(&self.mesh, here, 0.2) {
                Onward::There => break,
                Onward::Cross { to, .. } => {
                    here = self.place(to);
                    route.crossed();
                }
                Onward::Walk { to, .. } => {
                    let step = (to - here.point).with_y(0.0).clamp_length_max(STEP);
                    let moved = self.mesh.walk(here, here.point + step).place;
                    walked += self.grid.to_space(moved.point).distance(at);
                    here = moved;
                }
            }
        }
        assert!(self.grid.to_space(here.point).distance(end) < 0.5);
        walked
    }
}

/// The columns of a tile, asked for the way the engine's round ground is.
fn ground(grid: &Grid, key: TileKey, height: impl Fn(DVec3) -> f64) -> Columns {
    // The faces as `pulsar_solids::round` has them.
    const FACES: [[DVec3; 3]; 6] = [
        [DVec3::X, DVec3::NEG_Z, DVec3::Y],
        [DVec3::NEG_X, DVec3::Z, DVec3::Y],
        [DVec3::Y, DVec3::X, DVec3::NEG_Z],
        [DVec3::NEG_Y, DVec3::X, DVec3::Z],
        [DVec3::Z, DVec3::X, DVec3::Y],
        [DVec3::NEG_Z, DVec3::NEG_X, DVec3::Y],
    ];
    let (face, min, cell, side) = columns::wanted_around(grid, key).unwrap();
    let [out, a, b] = FACES[usize::from(face)];
    let mut columns = Columns::default();
    for (j, i) in (0..side).flat_map(|j| (0..side).map(move |i| (j, i))) {
        let along = |min: f64, at: u32| (min + (f64::from(at) + 0.5) * cell).tan();
        let up = (out + a * along(min[0], i) + b * along(min[1], j)).normalize();
        columns.push(grid, &[[height(up), f64::INFINITY]]);
    }
    columns.swapped()
}

/// A box standing on a ball, its middle at `middle`.
fn block(middle: DVec3, half: DVec3) -> Solid {
    let up = middle.normalize();
    let x = up.any_orthonormal_vector();
    let z = x.cross(up);
    let vertices: Vec<Vec3> = (0..8)
        .map(|i| {
            let sign = |bit: i32| if i & bit > 0 { 1.0 } else { -1.0 };
            (x * half.x * sign(1) + up * half.y * sign(2) + z * half.z * sign(4)).as_vec3()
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
    let triangles = sides
        .iter()
        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]);
    Solid {
        origin: middle,
        vertices,
        triangles: triangles.collect(),
        filled: true,
    }
}

#[test]
fn a_bare_ball_is_walked_the_shortest_way_round() {
    for radius in [12.0, 60.0] {
        let planet = Planet::new(radius, |_| 0.0, &[]);
        let (mut all, mut ideal) = (0.0, 0.0);
        for n in 0..60 {
            let (from, to) = (way(n) * radius, way(n * 7 + 100) * radius);
            let path = planet.search(from, to);
            let shortest = planet.around(from, to);
            assert!(!path.partial);
            assert!(
                path.length > shortest - 0.3 && path.length < shortest * 1.1 + 0.3,
                "{} for {shortest}",
                path.length
            );
            all += path.length;
            ideal += shortest;
        }
        assert!(all < ideal * 1.03, "{all} for {ideal}");
    }
}

#[test]
fn whoever_follows_a_path_gets_there_over_every_edge() {
    let radius = 40.0;
    let planet = Planet::new(radius, |_| 0.0, &[]);
    for n in 0..40 {
        let path = planet.search(way(n) * radius, way(n * 5 + 300) * radius);
        let length = path.length;
        let walked = planet.follow(path, |at| {
            assert!((at.length() - radius).abs() < 0.3, "{at}");
        });
        assert!(walked < length * 1.03 + 0.5, "{walked} for {length}");
    }
}

#[test]
fn a_wall_right_round_is_passed_at_its_gate() {
    // Along no edge of the cube, so it crosses them at odd places.
    let (radius, axis) = (50.0, DVec3::new(0.3, 1.0, 0.2).normalize());
    let gate = axis.any_orthonormal_vector();
    let is_wall =
        |up: DVec3| (up.dot(axis) * radius).abs() < 1.0 && up.angle_between(gate) * radius > 3.0;
    let planet = Planet::new(radius, |up| if is_wall(up) { 4.0 } else { 0.0 }, &[]);
    for n in 0..30 {
        let side = |n: usize| {
            let up = way(n);
            (up + axis * (0.4 - up.dot(axis))).normalize()
        };
        let (from, to) = (side(n) * radius, side(n + 50).reflect(axis) * radius);
        let path = planet.search(from, to);
        assert!(!path.partial);
        let least = planet.around(from, gate) + planet.around(gate, to);
        assert!(
            path.length > least - 6.0 && path.length < least * 1.1,
            "{}",
            path.length
        );
        planet.follow(path, |at| {
            assert!(!is_wall(at.normalize()), "in the wall at {at}");
        });
    }
}

#[test]
fn boxes_are_kept_clear_of_wherever_they_stand() {
    let radius = 45.0;
    // Half of them on the edges and corners of the cube's faces.
    let on_edge = |n: usize| {
        let mut up = way(n).signum();
        if n.is_multiple_of(4) {
            up[n / 4 % 3] *= 0.3;
        }
        up.normalize()
    };
    let at: Vec<DVec3> = (0..40)
        .map(|n| if n % 2 == 0 { on_edge(n) } else { way(n) })
        .collect();
    let half = DVec3::new(2.0, 2.0, 1.0);
    let blocks: Vec<Solid> = at.iter().map(|up| block(up * radius, half)).collect();
    let planet = Planet::new(radius, |_| 0.0, &blocks);
    let free = |up: DVec3| {
        at.iter()
            .all(|block| block.angle_between(up) * radius > 4.0)
    };
    let points: Vec<DVec3> = (500..700).map(way).filter(|up| free(*up)).collect();
    for pair in points.windows(2).take(40) {
        let path = planet.search(pair[0] * radius, pair[1] * radius);
        assert!(!path.partial);
        planet.follow(path, |at| {
            for block in blocks.iter().filter(|b| b.origin.distance(at) < 5.0) {
                let away = at - block.origin;
                let axis = |v: usize| block.vertices[v].as_dvec3() - block.vertices[0].as_dvec3();
                let out = [(1, half.x), (4, half.z)]
                    .map(|(v, half)| (away.dot(axis(v).normalize()).abs() - half).max(0.0));
                assert!(out[0].hypot(out[1]) > 0.3, "{at} is {out:?} from a box");
            }
        });
    }
}

#[test]
fn a_moat_is_crossed_by_its_bridge_and_not_without() {
    let radius = 35.0;
    // Round a corner of the cube, where three maps meet.
    let keep = DVec3::ONE.normalize();
    let moat = |up: DVec3| (up.angle_between(keep) * radius - 9.0).abs() < 1.5;
    let mut planet = Planet::new(radius, |up| if moat(up) { -6.0 } else { 0.0 }, &[]);
    let (outside, inside) = (-keep * radius, keep * radius);
    let path = planet.search(outside, inside);
    assert!(path.partial);
    let end = path.points.last().unwrap().point;
    let away = planet.around(end, inside);
    assert!((away - 11.0).abs() < 1.0, "it ends {away} from there");
    let aside = keep.any_orthonormal_vector();
    let on = |metres: f64| {
        let (sin, cos) = (metres / radius).sin_cos();
        (keep * cos + aside * sin) * radius
    };
    planet.mesh.set_crossings(vec![Crossing {
        id: 3,
        from: on(11.3),
        to: on(6.7),
        both_ways: true,
        cost: 5.0,
    }]);
    planet.mesh.settle();
    for (from, to) in [(outside, inside), (inside, outside)] {
        let path = planet.search(from, to);
        assert!(!path.partial);
        assert!(path.points.iter().any(|point| point.crossing == Some(3)));
        planet.follow(path, |_| {});
    }
}

#[test]
fn the_rim_is_seen_over_an_edge() {
    let radius = 40.0;
    // A pillar a metre from an edge of the cube, and people on the other side.
    let edge = DVec3::new(1.0, 1.0, 0.1).normalize();
    let across = DVec3::new(1.0, -1.0, 0.0).normalize();
    let on = |metres: f64| (edge + across * metres / radius).normalize() * radius;
    let pillar = block(on(1.0), DVec3::new(0.3, 3.0, 0.3));
    let planet = Planet::new(radius, |_| 0.0, &[pillar]);
    let here = planet.place(on(-0.6));
    let from = planet.mesh.rim(here, 3.0).expect("the pillar is near");
    // From the pillar to here, less what a body keeps from it.
    assert!(from.length() > 0.2 && from.length() < 1.4, "{from}");
    let further = here.point + DVec3::new(from.x, 0.0, from.y).normalize();
    let further = planet.grid.to_space(further);
    assert!(further.distance(on(1.0)) > on(-0.6).distance(on(1.0)) + 0.7);
}

#[test]
fn a_ray_from_above_meets_the_ground() {
    let planet = Planet::new(20.0, |_| 0.0, &[]);
    for n in 0..50 {
        let up = way(n);
        let hit = planet.mesh.hit(up * 50.0, -up).expect("ground all round");
        assert!((hit - 30.0).abs() < 0.3, "{hit}");
    }
}

#[test]
fn two_crowds_pass_through_each_other_over_an_edge() {
    const FRAME: f64 = 0.05;
    let (speed, wide) = (1.6, 0.35);
    let radius = 40.0;
    let planet = Planet::new(radius, |_| 0.0, &[]);
    let grid = &planet.grid;
    // They meet on a corner of the cube, from both sides.
    let middle = DVec3::ONE.normalize();
    let side = DVec3::new(1.0, -1.0, 0.0).normalize();
    let ahead = side.cross(middle);
    let spot = |n: usize, way: f64| {
        let (row, column) = ((n / 5) as f64, (n % 5) as f64 - 2.0);
        let out = middle * radius + ahead * way * (8.0 + row * 1.2) + side * column * 1.2;
        out.normalize() * radius
    };
    let mut all: Vec<_> = (0..40)
        .map(|i| {
            let way = if i < 20 { 1.0 } else { -1.0 };
            let (from, to) = (spot(i % 20, way), spot(i % 20, -way));
            let route = Route::new(planet.search(from, to));
            (planet.place(from), route, DVec2::ZERO, 0.0, false)
        })
        .collect();
    let mut closest = f64::MAX;
    let mut took = None;
    for step in 0..1200 {
        let seen = all.iter().map(|(place, _, velocity, ..)| One {
            mover: Mover {
                position: DVec2::new(place.point.x, place.point.z),
                velocity: *velocity,
                radius: wide,
                gives_way: true,
            },
            floor: place.point.y,
            height: 1.8,
        });
        let on = |one: &(Place, Route, DVec2, f64, bool)| OnBall {
            ball: 0,
            at: grid.to_space(one.0.point),
        };
        let on: Vec<_> = all.iter().map(|one| Some(on(one))).collect();
        let crowd = Crowd::around(&[*grid], seen.collect(), &on);
        let mut asks = Vec::new();
        for (who, (place, route, _, slow, there)) in all.iter_mut().enumerate() {
            let wanted = match route.onward(&planet.mesh, *place, 0.3) {
                Onward::Walk { to, .. } => grid.way(place.point, to).normalize_or_zero() * speed,
                _ => {
                    *there = true;
                    DVec2::ZERO
                }
            };
            asks.push(Ask {
                who,
                near: crowd.near(who, speed),
                wanted,
                speed,
                slow: *slow,
                hold: FRAME,
            });
        }
        let wall = |ask: &Ask| planet.mesh.rim(all[ask.who].0, WALL);
        let mut chosen = vec![Steered::default(); all.len()];
        crowd.steer(&asks, wall, &mut chosen);
        for ((one, chosen), ask) in all.iter_mut().zip(chosen).zip(asks) {
            let start = one.0.point;
            let walk = |from: Place, way: DVec2| {
                let to = grid.stepped(from.point, way * FRAME);
                planet.mesh.walk(from, to).place
            };
            let pushed = walk(one.0, chosen.shove);
            let moved = walk(pushed, chosen.velocity);
            let went = grid.way(pushed.point, moved.point) / FRAME;
            assert!(
                (went - chosen.velocity).length() < 0.05,
                "{went} for {chosen:?}"
            );
            one.2 = grid.turned(start, moved.point, went);
            let all_of_it = grid.way(start, moved.point) / FRAME;
            one.3 = patience(one.3, all_of_it, ask.wanted, FRAME);
            one.0 = moved;
        }
        let at: Vec<DVec3> = all.iter().map(|one| grid.to_space(one.0.point)).collect();
        for i in 0..at.len() {
            for j in 0..i {
                closest = closest.min(at[i].distance(at[j]));
            }
        }
        if all.iter().all(|one| one.4) {
            took = Some(f64::from(step) * FRAME);
            break;
        }
    }
    println!("took {took:?} s, closest {closest:.2} m");
    // About 21 m of way at 1.6 m/s, and as long again for the crush.
    assert!(took.is_some_and(|seconds| seconds < 28.0), "{took:?}");
    assert!(closest > wide, "walked through each other: {closest} m");
}

#[test]
fn the_tiles_near_a_point_are_those_of_a_look_at_all() {
    let grid = Grid::around(&Body::default(), 1.0, 60.0);
    let half = DVec3::new(0.5, 0.0, 0.5) * grid.tile_size();
    for n in 0..60 {
        let (at, reach) = (way(n) * 60.0, 5.0 + n as f64 % 25.0);
        let near = |key: &TileKey| {
            let middle = grid.to_space(key.origin(&grid) + half);
            middle.angle_between(at) * 60.0 <= reach + grid.tile_size()
        };
        let mut all: Vec<TileKey> = grid.all().filter(near).collect();
        all.sort_unstable();
        assert_eq!(grid.near(at, reach), all);
    }
}
