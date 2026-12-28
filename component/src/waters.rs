//! The level's liquids as its navmeshes are built with them
//! ([`npcs_nav::water`]), and what of them changes.
//!
//! What lies still is followed as it is: a lake that rises has the tiles
//! around it built again. Of one that is simulated it is looked at now and
//! then how high it stands around those who walk.

use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DQuat, DVec3};
use npcs_nav::water::Water;
use npcs_nav::{Columns, Grid, TileKey};
use pulsar_liquids::{Basin, Liquids, Pool, Surface};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::{Placement, Region};

use crate::planets::Planets;
use crate::types::InWater;

/// How often a playing level's liquids are looked at, and how often those that
/// move are around everyone.
const LOOK: Duration = Duration::from_millis(200);
const FLOWS: Duration = Duration::from_secs(4);
/// A surface that is higher or lower by less than this is where it was, metres.
const STEP: f64 = 0.1;
/// The same for one that is simulated: it is never quite still.
const WAVE: f64 = 0.25;
/// Places along the side of a tile where the height of those is read.
const SAMPLES: u32 = 8;

#[derive(Default)]
pub(crate) struct Waters {
    pub now: Arc<Liquids>,
    /// The planets as they were then, for they take their seas along.
    pub planets: Planets,
    /// Those that lie still, by what tiles are built from.
    known: Option<Vec<Pool>>,
    looked: Option<Instant>,
    flowed: Option<Instant>,
    /// The level's own tiles may not be what they were saved as any more.
    pub moves: bool,
}

impl Waters {
    /// See what there is now, adding where it is not as it was.
    pub fn follow(
        &mut self,
        world: &World,
        planets: &Planets,
        playing: bool,
        changed: &mut Vec<(Option<Entity>, Region)>,
    ) {
        let now = Instant::now();
        if playing && self.looked.is_some_and(|looked| now < looked + LOOK) {
            return;
        }
        self.looked = Some(now);
        let liquids = Liquids::of(world);
        let had_live = !self.now.live.is_empty();
        if self.known.is_some() && had_live == liquids.live.is_empty() {
            everywhere(planets, changed);
        }
        self.moves |= !liquids.live.is_empty();
        self.planets = planets.clone();
        let pools: Vec<Pool> = { liquids.still.iter() }
            .map(|pool| rounded(pool, planets))
            .collect();
        self.now = Arc::new(liquids);
        let Some(known) = &self.known else {
            self.known = Some(pools);
            return;
        };
        if *known == pools {
            return;
        }
        self.moves = true;
        let gone = known.iter().filter(|pool| !pools.contains(pool));
        let new = pools.iter().filter(|pool| !known.contains(pool));
        for pool in gone.chain(new) {
            match (pool.surface, pool.basin) {
                (Surface::Round { .. }, _) => {
                    let all = planets.all().iter();
                    changed.extend(all.map(|on| (Some(on.object), Region::EVERYWHERE)));
                }
                (Surface::Flat(_), None) => changed.push((None, Region::EVERYWHERE)),
                (Surface::Flat(_), Some(basin)) => {
                    let axes = [DVec3::X, DVec3::Y, DVec3::Z].map(|axis| basin.rotation * axis);
                    let half = axes[0].abs() * basin.half.x
                        + axes[1].abs() * basin.half.y
                        + axes[2].abs() * basin.half.z;
                    let (min, max) = (basin.middle - half, basin.middle + half);
                    changed.push((None, Region { min, max }));
                }
            }
        }
        self.known = Some(pools);
    }

    /// Whether it is time to look at how high those stand that move.
    pub fn is_due(&mut self) -> bool {
        let now = Instant::now();
        let is_due =
            !self.now.live.is_empty() && self.flowed.is_none_or(|flowed| now >= flowed + FLOWS);
        if is_due {
            self.flowed = Some(now);
        }
        is_due
    }
}

fn everywhere(planets: &Planets, changed: &mut Vec<(Option<Entity>, Region)>) {
    let all = planets.all().iter().map(|planet| Some(planet.object));
    changed.extend(all.chain([None]).map(|on| (on, Region::EVERYWHERE)));
}

/// `pool` as far as a tile tells it from another.
fn rounded(pool: &Pool, planets: &Planets) -> Pool {
    let round = |metres: f64| (metres / STEP).round() * STEP;
    // A planet moves and takes its lakes along.
    let around = |centre: DVec3| {
        let mut all = planets.all().iter().map(|planet| planet.at);
        all.find(|at| at.position.distance(centre) < STEP)
    };
    let on_planet = |basin: Basin, centre: DVec3| {
        let at = around(centre)?;
        let turned = at.rotation.inverse() * basin.rotation;
        let turned = turned.to_array().map(|part| (part * 1e3).round());
        Some(Basin {
            middle: at.to_local(basin.middle).to_array().map(round).into(),
            rotation: DQuat::from_array(turned),
            half: basin.half,
        })
    };
    Pool {
        object: Entity::DANGLING,
        surface: match pool.surface {
            Surface::Flat(height) => Surface::Flat(round(height)),
            Surface::Round { radius, .. } => Surface::Round {
                centre: DVec3::ZERO,
                radius: round(radius),
            },
        },
        basin: match pool.surface {
            Surface::Flat(_) => pool.basin,
            Surface::Round { centre, .. } => pool.basin.and_then(|basin| on_planet(basin, centre)),
        },
        flow: DVec3::ZERO,
        density: 0.0,
        ..*pool
    }
}

/// How deep each of some points is in the space of a planet, that is at `at`,
/// or of the level.
pub(crate) fn depths(
    liquids: &Liquids,
    planet: Option<Placement>,
) -> impl Fn(&[DVec3], &mut [Option<f64>]) {
    move |points, depths| {
        let points: Vec<DVec3> = match planet {
            Some(at) => points.iter().map(|&point| at.to_world(point)).collect(),
            None => points.to_vec(),
        };
        let mut wet = vec![None; points.len()];
        liquids.read(&points, &mut wet);
        for (depth, wet) in depths.iter_mut().zip(wet) {
            *depth = wet.map(|wet| wet.depth).filter(|&depth| depth > 0.0);
        }
    }
}

/// The water in and around a tile.
#[derive(Default)]
pub(crate) struct Near {
    /// How high it stands on the grid's map.
    pub levels: Vec<f64>,
    /// What makes it that: equal for equal water.
    pub numbers: Vec<i64>,
}

impl Near {
    /// What of `liquids` is at the tile over the ground `columns` and `solids`
    /// up to the height `top`; none where the body does not mind it.
    pub fn new(
        liquids: &Liquids,
        body: InWater,
        (grid, key): (&Grid, TileKey),
        planet: Option<Placement>,
        columns: Option<&Columns>,
        top: Option<f64>,
    ) -> Option<Self> {
        if body == InWater::Walks || liquids.is_empty() {
            return None;
        }
        let mut near = Self::default();
        let size = grid.tile_size();
        let on_map = |x: f64, y: f64, z: f64| key.origin(grid) + DVec3::new(x * size, y, z * size);
        let to_world = |map: DVec3| {
            let space = grid.to_space(map);
            planet.map_or(space, |at| at.to_world(space))
        };
        // Under the lowest ground there is nothing to swim in.
        let lowest = columns.and_then(|columns| columns.lowest(grid));
        for pool in &liquids.still {
            let middle = to_world(on_map(0.5, 0.0, 0.5));
            let level = match (pool.surface, planet) {
                (Surface::Flat(height), None) => height,
                (Surface::Round { centre, radius }, Some(_)) => radius - centre.distance(middle),
                _ => continue,
            };
            let is_low = lowest.is_some_and(|lowest| level - Water::deep(grid) <= lowest);
            if is_low || !pool.is_near(to_world(on_map(0.5, level, 0.5)), size) {
                continue;
            }
            let round = |number: f64| (number / STEP).round() as i64;
            near.levels.push(level);
            near.numbers.push(round(level));
            if let Some(basin) = pool.basin {
                // Where it is on a planet, whatever that does meanwhile.
                let to_space = |at: DVec3| planet.map_or(at, |planet| planet.to_local(at));
                let corner =
                    |x, z| basin.middle + basin.rotation * (basin.half * DVec3::new(x, -1.0, z));
                for corner in [corner(-1.0, -1.0), corner(1.0, -1.0), corner(-1.0, 1.0)] {
                    near.numbers.extend(to_space(corner).to_array().map(round));
                }
            }
        }
        if !liquids.live.is_empty() {
            let mut points = Vec::new();
            for (z, x) in (0..SAMPLES).flat_map(|z| (0..SAMPLES).map(move |x| (z, x))) {
                let [x, z] = [x, z].map(|at| (f64::from(at) + 0.5) / f64::from(SAMPLES));
                let on = columns.and_then(|columns| columns.top_at(grid, [x, z]));
                points.push(on_map(x, on.or(top).unwrap_or_default(), z));
            }
            let world: Vec<DVec3> = points.iter().copied().map(to_world).collect();
            let reach = size;
            if liquids
                .live
                .iter()
                .any(|live| live.is_near(world[world.len() / 2], reach))
            {
                let mut wet = vec![None; world.len()];
                for live in &liquids.live {
                    live.read(&world, &mut wet);
                }
                let surfaces = points
                    .iter()
                    .zip(wet)
                    .map(|(at, wet)| Some(at.y + wet?.depth));
                let surfaces: Vec<Option<f64>> = surfaces.collect();
                let highest = surfaces.iter().flatten().copied().reduce(f64::max);
                near.levels.extend(highest);
                if highest.is_some() {
                    let round = |height: f64| (height / WAVE).round() as i64;
                    let all = surfaces.iter().map(|at| at.map_or(i64::MIN, round));
                    near.numbers.extend(all);
                }
            }
        }
        if near.levels.is_empty() {
            return None;
        }
        near.numbers.push(i64::from(body == InWater::Swims));
        Some(near)
    }
}
