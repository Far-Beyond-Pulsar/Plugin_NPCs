//! What a long way costs: routes across a square kilometre.
//! `cargo bench -p npcs_nav --bench routes`

mod world;

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

use glam::DVec3;
use npcs_nav::path::Costs;
use npcs_nav::{Body, Grid, Navmesh, Path, Search, TileKey, Ways, build};

/// Tiles along a side.
const SIDE: i32 = 104;

fn mesh() -> Navmesh {
    let body = Body::default();
    let grid = Grid::of(&body, 1.0);
    let row = AtomicI32::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let tiles: Vec<_> = std::thread::scope(|scope| {
        let work = || {
            let mut made = Vec::new();
            loop {
                let z = row.fetch_add(1, Ordering::Relaxed);
                if z >= SIDE {
                    return made;
                }
                for key in (0..SIDE).map(|x| TileKey { x, z }) {
                    let ground = world::columns(&grid, key);
                    let everywhere = [(DVec3::splat(-1e4), DVec3::splat(1e4))];
                    let tile = build::tile(&body, &grid, key, [], Some(&ground), &[], &everywhere);
                    made.push((key, tile.expect("a tile").map(Arc::new)));
                }
            }
        };
        #[expect(
            clippy::needless_collect,
            reason = "every worker starts before the first is waited for"
        )]
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("a worker"))
            .collect()
    });
    let mut mesh = Navmesh::new(grid, Costs::default());
    let started = Instant::now();
    for (key, tile) in tiles {
        mesh.set_tile(key, tile);
    }
    println!("all tiles put in place in {:.1?}", started.elapsed());
    mesh
}

fn main() {
    let started = Instant::now();
    let mut mesh = mesh();
    let polygons: usize = mesh.tiles().map(|(_, tile)| tile.polygons.len()).sum();
    println!(
        "{} tiles, {polygons} polygons, built in {:.1?}",
        mesh.tiles().count(),
        started.elapsed()
    );

    let ends =
        [50.0..100.0, 200.0..300.0, 600.0..1000.0, 1000.0..1100.0].map(|apart| ends(&mesh, apart));
    println!("before the islands are known:");
    ends.iter().for_each(|ends| routes(&mesh, ends));
    let started = Instant::now();
    mesh.settle();
    println!("islands found in {:.1?}:", started.elapsed());
    println!("{:.1} MB of memory held", mesh.bytes() as f64 / 1e6);
    ends.iter().for_each(|ends| routes(&mesh, ends));
    println!("1,000 to one place, each alone and sharing their ways:");
    crowd(&mesh, 40.0);
    crowd(&mesh, 2000.0);
    let key = TileKey { x: 50, z: 50 };
    let tile = mesh.tile(key).cloned();
    let started = Instant::now();
    mesh.set_tile(key, tile);
    let placed = started.elapsed();
    mesh.settle();
    println!(
        "a tile put in place in {placed:.1?}, islands found again in {:.1?}",
        started.elapsed() - placed
    );
}

/// Everyone within `spread` metres of one corner goes to the opposite one.
fn crowd(mesh: &Navmesh, spread: f64) {
    let size = f64::from(SIDE) * mesh.grid().tile_size();
    let side = spread.min(size - 100.0);
    let mut any = numbers();
    let on = |point: &DVec3| mesh.nearest(*point, 1.0, 40.0).is_some();
    let mut somewhere = |low: f64, side: f64| {
        std::iter::repeat_with(|| DVec3::new(low + any() * side, 20.0, low + any() * side))
            .find(on)
            .expect("ground")
    };
    let to = somewhere(size - 60.0, 20.0);
    let leads = |from: &DVec3| {
        let search = Search::new(mesh, *from, to, 1.0, 40.0).expect("two ends");
        !search.finish(mesh).expect("a path").partial
    };
    let from: Vec<DVec3> = std::iter::repeat_with(|| somewhere(50.0, side))
        .filter(leads)
        .take(1000)
        .collect();
    let mut lengths = [Vec::new(), Vec::new()];
    let mut line = format!("  from {side:.0} m a side");
    for (sharing, lengths) in lengths.iter_mut().enumerate() {
        let started = Instant::now();
        let mut ways = Ways::default();
        for &from in &from {
            let mut search = Search::new(mesh, from, to, 1.0, 40.0).expect("two ends");
            let path = loop {
                if let Some(done) = search.step_with(mesh, &ways, 4096) {
                    break done.expect("a path");
                }
            };
            if sharing == 1 {
                ways.add(&search);
            }
            lengths.push(path.length);
        }
        line += &format!("; {:.1?}", started.elapsed());
    }
    let longer = lengths[1].iter().zip(&lengths[0]).map(|(b, a)| b / a - 1.0);
    let (all, most) = longer.fold((0.0, 0.0f64), |(all, most), by| (all + by, most.max(by)));
    println!(
        "{line}; {:.2}% longer, {:.1}% at most",
        all / 10.0,
        most * 100.0
    );
}

/// From 0 to 1, the same every time.
fn numbers() -> impl FnMut() -> f64 {
    let mut state = 1u64;
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    }
}

/// Pairs of points all over the square, the same every time.
fn ends(mesh: &Navmesh, apart: Range<f64>) -> Vec<(DVec3, DVec3)> {
    let size = f64::from(SIDE) * mesh.grid().tile_size();
    let mut any = numbers();
    let mut point = || DVec3::new(any() * size, 20.0, any() * size);
    let pairs = std::iter::repeat_with(|| (point(), point()));
    pairs
        .filter(|(from, to)| {
            let on = |point| mesh.nearest(point, 1.0, 40.0).is_some();
            apart.contains(&from.distance(*to)) && on(*from) && on(*to)
        })
        .take(100)
        .collect()
}

fn routes(mesh: &Navmesh, ends: &[(DVec3, DVec3)]) {
    let mut took = [Vec::new(), Vec::new()];
    let paths: Vec<Path> = ends
        .iter()
        .map(|&(from, to)| {
            let started = Instant::now();
            let search = Search::new(mesh, from, to, 1.0, 40.0).expect("two ends");
            let path = search.finish(mesh).expect("a path");
            took[usize::from(path.partial)].push(started.elapsed());
            path
        })
        .collect();
    let length: f64 = paths.iter().map(|path| path.length).sum();
    let mut line = format!("  {:.0} m on average", length / paths.len() as f64);
    for (what, took) in ["there", "without a way"].iter().zip(&mut took) {
        took.sort();
        if let Some(most) = took.last() {
            let (median, slow) = (took[took.len() / 2], took[took.len() * 95 / 100]);
            line += &format!(
                "; {} {what}: median {median:.2?}, 95% {slow:.2?}, most {most:.2?}",
                took.len()
            );
        }
    }
    println!("{line}");
}
