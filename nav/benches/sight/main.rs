//! What a look costs over ground: a square kilometre of hills, trees and
//! houses. `cargo bench -p npcs_nav --bench sight`

#[path = "../routes/world.rs"]
mod world;

use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec2, DVec3};
use npcs_nav::sight::{Screen, Screens};
use npcs_nav::{Body, Grid, TileKey};

/// Tiles along a side.
const SIDE: i32 = 104;
const LOOKS: usize = 10_000;

fn main() {
    let grid = Grid::of(&Body::default(), 1.0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let rows: Vec<i32> = (0..SIDE).collect();
    let made: Vec<_> = std::thread::scope(|scope| {
        let work = |rows: &[i32]| {
            let (mut made, mut spent) = (Vec::new(), Duration::ZERO);
            for key in rows
                .iter()
                .flat_map(|&z| (0..SIDE).map(move |x| TileKey { x, z }))
            {
                let ground = world::columns(&grid, key);
                let started = Instant::now();
                made.push((key, Screen::of(&ground, &grid).map(Arc::new)));
                spent += started.elapsed();
            }
            (made, spent)
        };
        let share = rows.len().div_ceil(threads);
        #[expect(
            clippy::needless_collect,
            reason = "every worker starts before the first is waited for"
        )]
        let workers: Vec<_> = rows
            .chunks(share)
            .map(|rows| scope.spawn(move || work(rows)))
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("a worker"))
            .collect()
    });
    let mut screens = Screens::new(grid);
    let (mut spent, mut bytes) = (Duration::ZERO, 0);
    for (tiles, took) in made {
        spent += took;
        for (key, screen) in tiles {
            bytes += screen.as_ref().map_or(0, |screen| screen.bytes());
            screens.set(key, screen);
        }
    }
    // The lowest open space that somebody fits in.
    let eye = |at: DVec2| {
        let mut feet = DVec3::new(at.x, -60.0, at.y);
        while screens.hides(feet, feet + DVec3::Y * 1.6) {
            feet.y += 0.25;
        }
        feet + DVec3::Y * 1.6
    };
    let tiles = (SIDE * SIDE) as u32;
    println!(
        "a tile takes {:.1?}; {tiles} hold {} MB",
        spent / tiles,
        bytes >> 20
    );

    let mut state = 11u64;
    let mut any = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    };
    for far in [10.0, 25.0, 50.0, 200.0] {
        let looks: Vec<(DVec3, DVec3)> = (0..LOOKS)
            .map(|_| {
                let from = DVec2::new(any(), any()) * 600.0 + 200.0;
                let to =
                    from + DVec2::from_angle(any() * std::f64::consts::TAU) * far * any().sqrt();
                (eye(from), eye(to))
            })
            .collect();
        let count =
            |looks: &[(DVec3, DVec3)]| looks.iter().filter(|(a, b)| screens.hides(*a, *b)).count();
        let mut times: Vec<Duration> = (0..41)
            .map(|_| {
                let started = Instant::now();
                std::hint::black_box(count(&looks));
                started.elapsed()
            })
            .collect();
        times.sort_unstable();
        println!(
            "{LOOKS} looks up to {far} m: {:.2?} on one core, {:.0}% hidden",
            times[times.len() / 2],
            count(&looks) as f64 * 100.0 / LOOKS as f64
        );
    }
}
