//! A made-up world, column by column: hills with terraces and cliffs, woods,
//! two-storey buildings with a door and a ramp, bridges.

use glam::DVec2;
use npcs_nav::{Columns, Grid, TileKey, columns};

/// Metres along a side of the square one thing stands in.
const LOT: f64 = 24.0;
/// Below everything.
const DEEP: f64 = -1000.0;

fn hash(x: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (z as u32).wrapping_mul(0x85EB_CA77)
        ^ seed.wrapping_mul(0xC2B2_AE3D);
    for shift in [15, 12] {
        h ^= h >> shift;
        h = h.wrapping_mul(0x2C1B_3C6D);
    }
    h ^ (h >> 15)
}

fn unit(x: i32, z: i32, seed: u32) -> f64 {
    f64::from(hash(x, z, seed) >> 8) / f64::from(1 << 24)
}

fn noise(p: DVec2, seed: u32) -> f64 {
    let (i, f) = (p.floor(), p - p.floor());
    let u = f * f * (DVec2::splat(3.0) - 2.0 * f);
    let corner = |dx: i32, dz: i32| unit(i.x as i32 + dx, i.y as i32 + dz, seed);
    let along = |dz| corner(0, dz) + (corner(1, dz) - corner(0, dz)) * u.x;
    along(0) + (along(1) - along(0)) * u.y
}

/// The land without anything on it.
fn land(p: DVec2) -> f64 {
    let height = noise(p / 140.0, 1) * 30.0 + noise(p / 40.0, 2) * 7.0 + noise(p / 9.0, 3) * 0.9;
    // A third of it is terraced: cliffs of 3 m, with ramps where they fade.
    let terraced = ((noise(p / 90.0, 4) - 0.55) * 8.0).clamp(0.0, 1.0);
    let steps = height / 3.0;
    let step = (steps.floor() + ((steps.fract() - 0.5) * 6.0 + 0.5).clamp(0.0, 1.0)) * 3.0;
    height + (step - height) * terraced
}

/// Adds what is solid at a point: from, to.
fn solids(at: DVec2, out: &mut Vec<[f64; 2]>) {
    let lot = (at / LOT).floor();
    let kind = unit(lot.x as i32, lot.y as i32, 9);
    let middle = (lot + 0.5) * LOT;
    let p = at - middle;
    let mut ground = land(at);
    if kind < 0.35 {
        building(p, land(middle), &mut ground, out);
    } else if kind < 0.75 && is_trunk(at) {
        out.push([ground - 1.0, ground + 8.0]);
    } else if (0.75..0.8).contains(&kind) && p.x.abs() < 1.5 && p.y.abs() < 11.0 {
        let deck = land(middle) + 4.0 * (1.0 - (p.y / 11.0).powi(2));
        if deck > ground + 0.05 {
            out.push([deck - 0.3, deck]);
        }
    }
    out.push([DEEP, ground]);
}

/// On a flat lot that fades into the hills.
fn building(p: DVec2, base: f64, ground: &mut f64, out: &mut Vec<[f64; 2]>) {
    let a = p.abs();
    *ground += (base - *ground) * ((11.5 - a.max_element()) / 3.0).clamp(0.0, 1.0);
    if a.x >= 7.0 || a.y >= 6.0 {
        return;
    }
    let mut add = |from: f64, to: f64| out.push([base + from, base + to]);
    if a.x > 6.7 || a.y > 5.7 {
        let door = p.y < -5.0 && a.x < 0.9;
        add(if door { 2.3 } else { 0.0 }, 6.0);
    }
    if a.x < 0.15 && p.y > -3.5 {
        add(0.0, 2.8);
    }
    if (4.9..6.5).contains(&p.x) && (-5.0..4.0).contains(&p.y) {
        let up = (p.y + 5.0) / 3.0;
        add(up - 0.2, up);
    } else {
        add(2.8, 3.0);
    }
    add(5.8, 6.0);
}

fn is_trunk(at: DVec2) -> bool {
    let cell = (at / 4.0).floor();
    (-1..=1)
        .flat_map(|z| (-1..=1).map(move |x| (x, z)))
        .any(|(dx, dz)| {
            let (x, z) = (cell.x as i32 + dx, cell.y as i32 + dz);
            let trunk =
                DVec2::new(f64::from(x) + unit(x, z, 12), f64::from(z) + unit(x, z, 13)) * 4.0;
            hash(x, z, 11) & 3 != 0 && trunk.distance(at) < 0.15 + unit(x, z, 11) * 0.35
        })
}

/// The ground under a tile.
pub fn columns(grid: &Grid, key: TileKey) -> Columns {
    let ([x, z], cell, side) = columns::wanted(grid, key);
    let (mut columns, mut solid, mut open) = (Columns::default(), Vec::new(), Vec::new());
    for i in 0..side * side {
        let aside = DVec2::new(f64::from(i % side), f64::from(i / side)) + 0.5;
        solid.clear();
        open.clear();
        solids(DVec2::new(x, z) + aside * cell, &mut solid);
        solid.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        let mut top = solid[0][1];
        for &[from, to] in &solid {
            if top < from {
                open.push([top, from]);
            }
            top = top.max(to);
        }
        open.push([top, f64::INFINITY]);
        columns.push(grid, &open);
    }
    columns
}
