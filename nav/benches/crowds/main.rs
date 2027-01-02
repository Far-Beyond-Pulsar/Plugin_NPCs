//! How crowds get past each other, and what ten thousand cost.
//! `cargo bench -p npcs_nav --bench crowds`

use std::sync::Arc;
use std::time::Instant;

use glam::{DVec2, DVec3};
use npcs_nav::avoid::{Mover, patience};
use npcs_nav::columns;
use npcs_nav::crowd::{Ask, Crowd, Near, One, Steered};
use npcs_nav::path::Costs;
use npcs_nav::walk::{Onward, Route, WALL};
use npcs_nav::{Body, Columns, Grid, Navmesh, Place, Search, build};

const FRAME: f64 = 0.05;
const RADIUS: f64 = 0.35;

/// Level ground with walls on it: the corners of each.
fn ground(size: DVec2, walls: &[[f64; 4]]) -> Navmesh {
    let body = Body::default();
    let grid = Grid::of(&body, 1.0);
    let mut mesh = Navmesh::new(grid, Costs::default());
    let within = [(DVec3::ZERO, DVec3::new(size.x, 10.0, size.y))];
    for key in build::tiles_touching(&grid, within[0].0, within[0].1) {
        let ([x, z], cell, side) = columns::wanted(&grid, key);
        let mut told = Columns::default();
        for i in 0..side * side {
            let at = [i % side, i / side].map(|n| (f64::from(n) + 0.5) * cell);
            let (x, z) = (x + at[0], z + at[1]);
            let walled = walls
                .iter()
                .any(|&[a, b, c, d]| (a..c).contains(&x) && (b..d).contains(&z));
            told.push(&grid, &[[if walled { 3.0 } else { 0.0 }, f64::INFINITY]]);
        }
        let tile = build::tile(&body, &grid, key, [], Some(&told), &[], &within);
        mesh.set_tile(key, tile.expect("a tile").map(Arc::new));
    }
    mesh.settle();
    mesh
}

struct Walker {
    place: Place,
    goal: DVec3,
    speed: f64,
    route: Route,
    velocity: DVec2,
    slow: f64,
    took: Option<f64>,
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}

fn numbers(seed: u64) -> impl FnMut() -> f64 {
    let mut state = seed;
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    }
}

/// Walls, and who goes from where to where.
fn scene(name: &str, seed: u64) -> (DVec2, Vec<[f64; 4]>, Vec<(DVec2, DVec2)>) {
    let mut any = numbers(seed);
    let mut jitter = |at: DVec2, by: f64| at + (DVec2::new(any(), any()) - 0.5) * by;
    let two_ways = |i: i32, at: DVec2, size: DVec2| {
        let other = size - at;
        if i % 2 == 0 {
            (at, DVec2::new(other.x, at.y))
        } else {
            (DVec2::new(other.x, at.y), at)
        }
    };
    let row = |i: i32, of: i32| (f64::from(i / of), f64::from(i % of));
    match name {
        "160 both ways in a 5 m corridor" => {
            let size = DVec2::new(80.0, 9.0);
            let walls = vec![[0.0, 0.0, 80.0, 2.0], [0.0, 7.0, 80.0, 9.0]];
            let all = (0..160).map(|i| {
                let (back, side) = row(i / 2, 5);
                let at = DVec2::new(28.0 - back * 1.3, 2.6 + side * 0.95);
                two_ways(i, jitter(at, 0.2), size)
            });
            (size, walls, all.collect())
        }
        "50 both ways through a 2.4 m door" => {
            let size = DVec2::new(40.0, 20.0);
            let walls = vec![[19.75, 0.0, 20.25, 8.8], [19.75, 11.2, 20.25, 20.0]];
            let all = (0..50).map(|i| {
                let (back, side) = row(i / 2, 5);
                let at = DVec2::new(17.5 - back * 1.2, 7.6 + side * 1.2);
                two_ways(i, jitter(at, 0.3), size)
            });
            (size, walls, all.collect())
        }
        "200 out of one 2.4 m door" => {
            let size = DVec2::new(50.0, 24.0);
            let walls = vec![[24.75, 0.0, 25.25, 10.8], [24.75, 13.2, 25.25, 24.0]];
            let all = (0..200).map(|i| {
                let (back, side) = row(i, 20);
                let at = jitter(DVec2::new(22.0 - back, 2.5 + side), 0.2);
                (at, DVec2::new(35.0 + back, at.y))
            });
            (size, walls, all.collect())
        }
        "80 in a circle swap sides" => {
            let size = DVec2::splat(34.0);
            let all = (0..80).map(|i| {
                let at = DVec2::from_angle(f64::from(i) / 80.0 * std::f64::consts::TAU) * 12.0;
                (jitter(size / 2.0 + at, 0.2), size / 2.0 - at)
            });
            (size, Vec::new(), all.collect())
        }
        "400 every way in the open" => {
            let size = DVec2::splat(40.0);
            let spot = |i: i32| DVec2::new(f64::from(i % 20), f64::from(i / 20)) * 1.8 + 2.5;
            let all = (0..400).map(|i| (jitter(spot(i), 0.8), jitter(spot(i * 151 % 400), 0.8)));
            (size, Vec::new(), all.collect())
        }
        _ => unreachable!(),
    }
}

fn walkers(mesh: &Navmesh, ends: &[(DVec2, DVec2)], seed: u64) -> Vec<Walker> {
    let mut any = numbers(seed ^ 77);
    let on = |at: DVec2| DVec3::new(at.x, 0.0, at.y);
    let all = ends.iter().map(|&(from, goal)| {
        let place = mesh.nearest(on(from), 2.0, 1.0).expect("ground");
        let search = Search::new(mesh, place.point, on(goal), 2.0, 1.0).expect("two ends");
        Walker {
            place,
            goal: on(goal),
            speed: 1.2 + any() * 0.5,
            route: Route::new(search.finish(mesh).expect("a way")),
            velocity: DVec2::ZERO,
            slow: 0.0,
            took: None,
        }
    });
    all.collect()
}

fn crowd(all: &[Walker]) -> Crowd {
    let ones = all.iter().map(|one| One {
        mover: Mover {
            position: if one.took.is_some() {
                DVec2::splat(-1e3)
            } else {
                flat(one.place.point)
            },
            velocity: one.velocity,
            radius: RADIUS,
            gives_way: true,
        },
        floor: one.place.point.y,
        height: 1.8,
    });
    Crowd::new(ones.collect())
}

/// `None` when it is there.
fn wanted(mesh: &Navmesh, one: &mut Walker) -> Option<DVec2> {
    if one.route.is_lost() {
        let search = Search::new(mesh, one.place.point, one.goal, 2.0, 1.0).expect("two ends");
        one.route = Route::new(search.finish(mesh).expect("a way"));
    }
    match one.route.onward(mesh, one.place, 0.3) {
        Onward::Walk { to, .. } => {
            Some((flat(to) - flat(one.place.point)).normalize_or_zero() * one.speed)
        }
        _ => None,
    }
}

/// From the nearest wall, which the navmesh ends a radius before.
fn wall(mesh: &Navmesh, one: &Walker) -> Option<DVec2> {
    let from = mesh.rim(one.place, WALL)?;
    Some(from + from.normalize_or_zero() * RADIUS)
}

fn ask(one: &Walker, who: usize, near: Near, wanted: DVec2) -> Ask {
    Ask {
        who,
        near,
        wanted,
        speed: one.speed,
        slow: one.slow,
        hold: FRAME,
    }
}

fn step(mesh: &Navmesh, all: &mut [Walker], now: f64) {
    let crowd = crowd(all);
    let mut asks = Vec::new();
    for (who, one) in all
        .iter_mut()
        .enumerate()
        .filter(|(_, one)| one.took.is_none())
    {
        let wanted = wanted(mesh, one).unwrap_or_else(|| {
            one.took = Some(now);
            DVec2::ZERO
        });
        asks.push(ask(one, who, crowd.near(who, one.speed), wanted));
    }
    let mut told = vec![Steered::default(); asks.len()];
    crowd.steer(&asks, |ask| wall(&mesh, &all[ask.who]), &mut told);
    for (ask, told) in asks.iter().zip(told) {
        let one = &mut all[ask.who];
        let walk = |from: Place, way: DVec2| {
            let to = from.point + DVec3::new(way.x, 0.0, way.y) * FRAME;
            mesh.walk(from, to).place
        };
        let start = one.place.point;
        let pushed = walk(one.place, told.shove);
        let moved = walk(pushed, told.velocity);
        one.velocity = flat(moved.point - pushed.point) / FRAME;
        one.place = moved;
        one.slow = patience(
            one.slow,
            flat(moved.point - start) / FRAME,
            ask.wanted,
            FRAME,
        );
    }
}

/// One core, everyone deciding at once.
fn cost(count: usize, side: f64) {
    let mesh = ground(DVec2::splat(side), &[]);
    let mut any = numbers(5);
    let mut spot = || DVec2::new(any(), any()) * (side - 4.0) + 2.0;
    let ends: Vec<_> = (0..count).map(|_| (spot(), spot())).collect();
    let mut all = walkers(&mesh, &ends, 3);
    for _ in 0..20 {
        step(&mesh, &mut all, 0.0);
    }
    let started = Instant::now();
    let crowd = crowd(&all);
    let sorted = started.elapsed();
    let near: Vec<_> = (0..count).map(|who| crowd.near(who, 1.4)).collect();
    let found = started.elapsed();
    let wanted: Vec<_> = all.iter_mut().map(|one| wanted(&mesh, one)).collect();
    let aimed = started.elapsed();
    let asks: Vec<Ask> = (0..count)
        .map(|who| ask(&all[who], who, near[who], wanted[who].unwrap_or_default()))
        .collect();
    let mut told = vec![Steered::default(); count];
    crowd.steer(&asks, |ask| wall(&mesh, &all[ask.who]), &mut told);
    let steered = started.elapsed();
    let moved: Vec<_> = all
        .iter()
        .zip(&told)
        .map(|(one, told)| {
            let v = told.velocity + told.shove;
            mesh.walk(
                one.place,
                one.place.point + DVec3::new(v.x, 0.0, v.y) * FRAME,
            )
        })
        .collect();
    let tight = asks.iter().filter(|ask| crowd.is_tight(ask)).count();
    println!(
        "{count} on {side} m a side, one core: grid {sorted:.2?}, neighbours {:.2?}, way ahead {:.2?}, steering {:.2?} ({tight} by the network), moving {:.2?}",
        found - sorted,
        aimed - found,
        steered - aimed,
        started.elapsed() - steered
    );
    std::hint::black_box(moved);
}

fn main() {
    cost(10_000, 300.0);
    cost(10_000, 150.0);
    println!(
        "{:<36}{:>9}{:>12}{:>9}{:>14}{:>11}",
        "", "there", "time", "last", "overlapping", "deepest"
    );
    for name in [
        "160 both ways in a 5 m corridor",
        "50 both ways through a 2.4 m door",
        "200 out of one 2.4 m door",
        "80 in a circle swap sides",
        "400 every way in the open",
    ] {
        let seeds = 1..=4;
        let runs: Vec<[f64; 5]> = std::thread::scope(|scope| {
            let run = |seed| scope.spawn(move || run(name, seed));
            #[expect(
                clippy::needless_collect,
                reason = "every run starts before the first is waited for"
            )]
            let runs: Vec<_> = seeds.map(run).collect();
            runs.into_iter()
                .map(|run| run.join().expect("a run"))
                .collect()
        });
        let mean = |n: usize| runs.iter().map(|run| run[n]).sum::<f64>() / runs.len() as f64;
        println!(
            "{name:<36}{:>8.1}%{:>11.2}x{:>7.1} s{:>12.2} s{:>9.2} m",
            mean(0),
            mean(1),
            mean(2),
            mean(3),
            mean(4)
        );
    }
}

/// How many get there in two minutes, how long they take against alone, when
/// the last one is there, for how long one overlaps another by over 10 cm, and
/// by how much at most.
fn run(name: &str, seed: u64) -> [f64; 5] {
    let (size, walls, ends) = scene(name, seed);
    let mesh = ground(size, &walls);
    let mut all = walkers(&mesh, &ends, seed);
    let alone: Vec<f64> = all
        .iter()
        .map(|one| one.route.path.length / one.speed)
        .collect();
    let (mut over, mut deepest, mut now) = (0.0, 0.0f64, 0.0);
    while now < 120.0 && all.iter().any(|one| one.took.is_none()) {
        now += FRAME;
        step(&mesh, &mut all, now);
        let on: Vec<DVec2> = all
            .iter()
            .filter(|one| one.took.is_none())
            .map(|one| flat(one.place.point))
            .collect();
        for (i, a) in on.iter().enumerate() {
            let away = on
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, b)| a.distance(*b));
            let deep = RADIUS * 2.0 - away.fold(f64::MAX, f64::min);
            over += if deep > 0.1 { FRAME } else { 0.0 };
            deepest = deepest.max(deep);
        }
    }
    let took = |one: &Walker| one.took.unwrap_or(120.0);
    let count = all.len() as f64;
    let there = all.iter().filter(|one| one.took.is_some()).count() as f64;
    let late = all
        .iter()
        .zip(&alone)
        .map(|(one, alone)| took(one) / alone)
        .sum::<f64>();
    let last = all.iter().map(took).fold(0.0, f64::max);
    [
        there / count * 100.0,
        late / count,
        last,
        over / count,
        deepest,
    ]
}
