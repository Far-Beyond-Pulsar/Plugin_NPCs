//! How long open space takes: building its tiles and finding ways through
//! them, over hills with woods and between the towers of a town.
//! `cargo bench -p npcs_nav --bench open`

use std::sync::Arc;
use std::time::Instant;

use glam::{DVec3, dvec3};
use npcs_nav::open::{self, OpenSpace, OpenTile};
use npcs_nav::{Columns, TileKey, columns};

/// What is solid over and under a place.
type Ground = fn(f64, f64) -> Vec<[f64; 2]>;

const DOWN: f64 = f64::NEG_INFINITY;

fn noise(x: i64, z: i64) -> f64 {
    let mut bits = (x.wrapping_mul(0x9E37_79B9) ^ z.wrapping_mul(0x85EB_CA6B)) as u64;
    bits = (bits ^ (bits >> 15)).wrapping_mul(0x2C1B_3C6D_9E37_79B9);
    (bits >> 40) as f64 / (1u64 << 24) as f64
}

/// Hills, with a tree every few metres.
fn woods(x: f64, z: f64) -> Vec<[f64; 2]> {
    let hill = 18.0 * (x * 0.021).sin() * (z * 0.017).cos() + 4.0 * (x * 0.09 + z * 0.07).sin();
    let mut solid = vec![[DOWN, hill]];
    let (i, j) = ((x / 9.0).floor(), (z / 9.0).floor());
    let tree = noise(i as i64, j as i64);
    let (at_x, at_z) = ((i + 0.3 + tree * 0.4) * 9.0, (j + 0.5) * 9.0);
    let off = (x - at_x).hypot(z - at_z);
    if tree > 0.3 {
        if off < 0.4 {
            solid.push([hill, hill + 8.0]);
        }
        if off < 2.5 {
            solid.push([hill + 5.0, hill + 5.0 + 6.0 * tree]);
        }
    }
    solid
}

/// Streets between towers, with bridges from one to the next.
fn town(x: f64, z: f64) -> Vec<[f64; 2]> {
    let mut solid = vec![[DOWN, 0.0]];
    let (i, j) = ((x / 30.0).floor(), (z / 30.0).floor());
    let (u, v) = (x - i * 30.0, z - j * 30.0);
    let height = 15.0 + 60.0 * noise(i as i64, j as i64);
    if (5.0..25.0).contains(&u) && (5.0..25.0).contains(&v) {
        // Rooms of four metres, open on the west side.
        let is_room = u < 15.0 && (10.0..20.0).contains(&v);
        let mut floor = 0.0;
        while is_room && floor + 4.0 < height {
            solid.push([floor + 3.6, floor + 4.0]);
            floor += 4.0;
        }
        solid.push([floor, height]);
    } else if (14.0..16.0).contains(&v) {
        solid.push([12.0, 12.6]);
    }
    solid
}

/// What is open between and over what is solid.
fn open_over(mut solid: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    solid.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut open: Vec<[f64; 2]> = Vec::new();
    for [bottom, top] in solid {
        match open.last_mut() {
            Some(last) if bottom <= last[0] => last[0] = top.max(last[0]),
            Some(last) => {
                last[1] = bottom;
                open.push([top, f64::INFINITY]);
            }
            None => open.push([top, f64::INFINITY]),
        }
    }
    open
}

fn build(ground: Ground, space: &mut OpenSpace, reach: i32) -> (f64, usize, usize) {
    let grid = *space.grid();
    let (mut took, mut boxes, mut size) = (0.0, 0, 0);
    for z in -reach..reach {
        for x in -reach..reach {
            let key = TileKey { x, z };
            let (low, cell, side) = columns::wanted(&grid, key);
            let mut solids = Columns::default();
            for z in 0..side {
                for x in 0..side {
                    let at = [x, z].map(|n| (f64::from(n) + 0.5) * cell);
                    solids.push(&grid, &open_over(ground(low[0] + at[0], low[1] + at[1])));
                }
            }
            let start = Instant::now();
            let tile = OpenTile::new(&grid, key, [], Some(&solids), None);
            took += start.elapsed().as_secs_f64();
            boxes += tile.boxes();
            size += tile.size();
            space.insert(key, Arc::new(tile));
        }
    }
    let tiles = (4 * reach * reach) as usize;
    (took / tiles as f64, boxes / tiles, size / tiles)
}

fn main() {
    for (name, ground, radius, reach) in [
        ("woods", woods as Ground, 0.5, 8),
        ("town", town, 0.5, 8),
        ("town, small body", town, 0.3, 12),
    ] {
        let mut space = OpenSpace::new(open::grid(radius, radius * 2.0, None));
        let (tile, boxes, size) = build(ground, &mut space, reach);
        let across = space.grid().tile_size() * f64::from(reach) * 0.9;
        println!(
            "{name}: a tile {:.2} ms, {boxes} boxes, {} KB; {across:.0} m each way",
            tile * 1e3,
            size / 1024
        );
        for (what, height) in [("low", 2.0), ("high", 70.0)] {
            let mut times = Vec::new();
            let (mut looked_at, mut longer, mut short) = (0, 0.0, 0);
            for n in 0..400_i64 {
                let place = |k: i64| {
                    let at = [noise(n, k), noise(k, n + 7)].map(|it| (it * 2.0 - 1.0) * across);
                    let floor = ground(at[0], at[1])[0][1];
                    dvec3(at[0], floor + height, at[1])
                };
                let (from, to): (DVec3, DVec3) = (place(1), place(2));
                let start = Instant::now();
                let Ok(flight) = space.flight(from, to) else {
                    continue;
                };
                times.push(start.elapsed().as_secs_f64() * 1e6);
                looked_at += flight.looked_at;
                longer += flight.length / from.distance(to);
                short += usize::from(flight.partial);
            }
            times.sort_by(f64::total_cmp);
            let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
            println!(
                "  {what}: {} ways, half within {:.0} us, 95% within {:.0}, most {:.0}; \
                 {} boxes looked at, {:.3} times the straight line, {short} fell short",
                times.len(),
                at(0.5),
                at(0.95),
                at(1.0),
                looked_at / times.len(),
                longer / times.len() as f64
            );
        }
    }
}
