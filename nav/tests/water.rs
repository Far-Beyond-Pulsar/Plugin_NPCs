//! Lakes and seas in a navmesh: one way leads through them and over land.

use std::sync::Arc;

use glam::DVec3;
use npcs_nav::build::{self, Area, AreaKind, Under};
use npcs_nav::columns;
use npcs_nav::path::Costs;
use npcs_nav::tile::{PLAIN_GROUND, SWUM};
use npcs_nav::water::Water;
use npcs_nav::{Body, Columns, Grid, Navmesh, Path, Search, TileKey};

const SKY: f64 = f64::INFINITY;

fn at(x: f64, y: f64, z: f64) -> DVec3 {
    DVec3::new(x, y, z)
}

/// The open spaces of a column.
type Open<'a> = &'a dyn Fn(f64, f64) -> Vec<[f64; 2]>;

/// 40 m a side of ground, under water up to `level`.
struct Shore<'a> {
    open: Open<'a>,
    level: f64,
    is_swum: bool,
    areas: Vec<Area>,
    cost: f32,
}

impl<'a> Shore<'a> {
    fn new(open: Open<'a>, level: f64) -> Self {
        Self {
            open,
            level,
            is_swum: true,
            areas: Vec::new(),
            cost: 1.0,
        }
    }

    fn mesh(&self) -> Navmesh {
        let body = Body::default();
        let grid = Grid::of(&body, 1.0);
        let mut costs = vec![1.0; usize::from(SWUM) + 1];
        costs[usize::from(SWUM)] = self.cost;
        let mut mesh = Navmesh::new(grid, Costs(costs));
        let within = [(at(0.0, -50.0, 0.0), at(40.0, 50.0, 40.0))];
        let depths = |points: &[DVec3], out: &mut [Option<f64>]| {
            for (point, out) in points.iter().zip(out) {
                *out = Some(self.level - point.y).filter(|&depth| depth > 0.0);
            }
        };
        let water = Water {
            depths: &depths,
            levels: &[self.level],
            is_swum: self.is_swum,
        };
        for key in build::tiles_touching(&grid, within[0].0, within[0].1) {
            let ([x, z], cell, side) = columns::wanted(&grid, key);
            let mut ground = Columns::default();
            for (i, j) in (0..side).flat_map(|j| (0..side).map(move |i| (i, j))) {
                let middle = |low: f64, n: u32| low + (f64::from(n) + 0.5) * cell;
                ground.push(&grid, &(self.open)(middle(x, i), middle(z, j)));
            }
            let under = Under {
                ground: Some(&ground),
                water: Some(&water),
            };
            let tile = build::tile(&body, &grid, key, [], under, &self.areas, &within);
            mesh.set_tile(key, tile.unwrap().map(Arc::new));
        }
        mesh.settle();
        mesh
    }
}

/// How high the feet of one who swims are.
fn feet(grid: &Grid, level: f64) -> f64 {
    level - Water::deep(grid)
}

fn search(mesh: &Navmesh, from: DVec3, to: DVec3) -> Option<Path> {
    let path = Search::new(mesh, from, to, 0.5, 2.0).ok()?.finish(mesh);
    path.ok().filter(|path| !path.partial)
}

/// What is under foot at `at`.
fn ground_at(mesh: &Navmesh, at: DVec3) -> Option<(u8, f64)> {
    let place = mesh.nearest(at, 0.3, 1.0)?;
    Some((mesh.ground(place.polygon)?, place.point.y))
}

/// A lake from one side to the other, 1 in 4 down to 4 m and up again.
fn lake(x: f64, _: f64) -> Vec<[f64; 2]> {
    let shore = (x - 20.0).abs() - 14.0;
    vec![[(shore * 0.5).clamp(-4.0, 0.0), SKY]]
}

const WEST: DVec3 = DVec3::new(2.0, 0.0, 20.0);
const EAST: DVec3 = DVec3::new(38.0, 0.0, 20.0);

#[test]
fn a_lake_is_swum_from_shore_to_shore() {
    let mesh = Shore::new(&lake, -0.2).mesh();
    let path = search(&mesh, WEST, EAST).expect("a way through the lake");
    assert!(path.length < 40.0, "{}", path.length);
    let float = feet(mesh.grid(), -0.2);
    let (ground, height) = ground_at(&mesh, at(20.0, float, 20.0)).unwrap();
    assert_eq!(ground, SWUM);
    assert!((height - float).abs() < 0.11, "{height} for {float}");
    // As far as they can stand they walk on the bed.
    let wades = at(7.0, -0.5, 20.0);
    let (ground, height) = ground_at(&mesh, wades).unwrap();
    assert_eq!(ground, PLAIN_GROUND);
    assert!((height + 0.5).abs() < 0.15, "{height}");
    // Nobody is on the bed of the deep part.
    assert!(ground_at(&mesh, at(20.0, -4.0, 20.0)).is_none());
}

#[test]
fn who_does_not_swim_stays_where_it_can_stand() {
    let mut shore = Shore::new(&lake, -0.2);
    shore.is_swum = false;
    let mesh = shore.mesh();
    assert!(search(&mesh, WEST, EAST).is_none());
    assert!(ground_at(&mesh, at(7.0, -0.5, 20.0)).is_some());
    let float = feet(mesh.grid(), -0.2);
    assert!(ground_at(&mesh, at(20.0, float, 20.0)).is_none());
}

#[test]
fn a_bridge_is_worth_its_detour() {
    // Along one side it is dry.
    let bridged = |x: f64, z: f64| {
        if z < 6.0 {
            vec![[0.0, SKY]]
        } else {
            lake(x, z)
        }
    };
    let mut shore = Shore::new(&bridged, -0.2);
    let through = |mesh: &Navmesh| {
        let path = search(mesh, WEST, EAST).unwrap();
        path.points.iter().all(|at| at.point.z > 7.0)
    };
    assert!(through(&shore.mesh()));
    shore.cost = 4.0;
    assert!(!through(&shore.mesh()));
}

#[test]
fn a_quay_is_too_high_to_climb_from_the_water() {
    let pool = |x: f64, _: f64| vec![[if x > 10.0 { -4.0 } else { 0.0 }, SKY]];
    let mesh = Shore::new(&pool, -0.2).mesh();
    assert!(search(&mesh, WEST, at(20.0, -1.4, 20.0)).is_none());
}

#[test]
fn a_flooded_tunnel_is_no_way_and_a_cave_with_air_is() {
    // A wall across, its foot in 6 m of water, with a tunnel through it.
    let tunnel = |roof: f64| {
        move |x: f64, _: f64| {
            if (x - 20.0).abs() < 3.0 {
                vec![[-6.0, roof], [9.0, SKY]]
            } else {
                vec![[-6.0, SKY]]
            }
        }
    };
    for (roof, leads_through) in [(-1.0, false), (2.0, true)] {
        let open = tunnel(roof);
        let mesh = Shore::new(&open, 0.0).mesh();
        let float = feet(mesh.grid(), 0.0);
        let path = search(&mesh, WEST.with_y(float), EAST.with_y(float));
        assert_eq!(path.is_some(), leads_through, "under a roof at {roof}");
        assert!(ground_at(&mesh, at(20.0, -6.0, 20.0)).is_none());
    }
}

#[test]
fn a_sea_needs_no_floor() {
    let islands = |x: f64, _: f64| {
        let out = (x - 20.0).abs();
        match out < 10.0 {
            true => Vec::new(),
            false => vec![[((out - 14.0) * 0.5).clamp(-2.0, 0.0), SKY]],
        }
    };
    let mesh = Shore::new(&islands, -0.2).mesh();
    assert!(search(&mesh, WEST, EAST).is_some());
    let float = feet(mesh.grid(), -0.2);
    assert_eq!(ground_at(&mesh, at(20.0, float, 20.0)).unwrap().0, SWUM);
}

#[test]
fn a_kind_of_ground_over_water_does_not_dry_it_and_a_block_does_close_it() {
    let mut shore = Shore::new(&lake, -0.2);
    let area = |kind| Area {
        outline: [(15.0, 0.0), (25.0, 0.0), (25.0, 40.0), (15.0, 40.0)]
            .map(|(x, z)| glam::DVec2::new(x, z))
            .to_vec(),
        low: -10.0,
        high: 10.0,
        kind,
    };
    shore.areas = vec![area(AreaKind::Ground(1))];
    let mesh = shore.mesh();
    let middle = at(20.0, feet(mesh.grid(), -0.2), 20.0);
    assert_eq!(ground_at(&mesh, middle).unwrap().0, SWUM);
    shore.areas = vec![area(AreaKind::Blocked)];
    let mesh = shore.mesh();
    assert!(ground_at(&mesh, middle).is_none());
    assert!(search(&mesh, WEST, EAST).is_none());
}

#[test]
fn a_sea_round_a_planet_is_swum() {
    // Two caps of land at the poles, and 3 m of water between them.
    let (body, radius) = (Body::default(), 30.0);
    let grid = Grid::around(&body, 1.0, radius);
    let height = |out: DVec3| ((out.y.abs() - 0.8) * 10.0).clamp(-3.0, 0.5);
    let mut mesh = Navmesh::new(grid, Costs::default());
    let depths = |points: &[DVec3], out: &mut [Option<f64>]| {
        for (point, out) in points.iter().zip(out) {
            *out = Some(radius - point.length()).filter(|&depth| depth > 0.0);
        }
    };
    let water = Water {
        depths: &depths,
        levels: &[0.0],
        is_swum: true,
    };
    for key in grid.all() {
        let ground = ground_of(&grid, key, &height);
        let under = Under {
            ground: Some(&ground),
            water: Some(&water),
        };
        let tile = build::tile(&body, &grid, key, [], under, &[], &[]).unwrap();
        mesh.set_tile(key, tile.map(Arc::new));
    }
    mesh.settle();
    let (north, south) = (DVec3::Y * (radius + 0.5), DVec3::NEG_Y * (radius + 0.5));
    let search = Search::new(&mesh, north, south, 1.0, 3.0).unwrap();
    let path = search.finish(&mesh).unwrap();
    assert!(!path.partial);
    let around = std::f64::consts::PI * radius;
    assert!((path.length / around - 1.0).abs() < 0.1, "{}", path.length);
}

fn ground_of(grid: &Grid, key: TileKey, height: &dyn Fn(DVec3) -> f64) -> Columns {
    let (low, cell, side) = columns::wanted(grid, key);
    let mut ground = Columns::default();
    for (x, z) in (0..side).flat_map(|z| (0..side).map(move |x| (x, z))) {
        let on = DVec3::new(
            low[0] + (f64::from(x) + 0.5) * cell,
            0.0,
            low[1] + (f64::from(z) + 0.5) * cell,
        );
        ground.push(grid, &[[height(grid.to_space(on).normalize()), SKY]]);
    }
    ground
}
