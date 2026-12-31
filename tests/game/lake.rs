//! A liquid of the tests' own: everything under a level is in it.

#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use glam::DVec3;
use pulsar_liquids::{
    Lift, Liquid, LiquidsRegistration, LiveLiquid, Pool, Solid, Surface, Swell, Waves,
    WavesRegistration, Wet,
};
use pulsar_scenedb::{Entity, World};

/// The liquid of a test: a level at `mm` millimetres, still or simulated.
#[derive(Clone)]
pub struct Lake {
    pub mm: Arc<AtomicI64>,
    /// How far its waves lift all of it now, millimetres.
    pub wave: Arc<AtomicI64>,
    pub moves: bool,
    /// m/s.
    pub flow: DVec3,
}

impl Lake {
    /// Into `world`, everywhere under `level` metres.
    pub fn fill(world: &mut World, level: f64, moves: bool) -> Self {
        Self::river(world, level, moves, DVec3::ZERO)
    }

    /// The same, flowing.
    pub fn river(world: &mut World, level: f64, moves: bool, flow: DVec3) -> Self {
        let lake = Self {
            mm: Arc::new(AtomicI64::new((level * 1000.0) as i64)),
            wave: Arc::default(),
            moves,
            flow,
        };
        let entity = world.spawn();
        world.insert(entity, lake.clone());
        lake
    }

    pub fn set(&self, level: f64) {
        self.mm.store((level * 1000.0) as i64, Ordering::Relaxed);
    }

    pub fn level(&self) -> f64 {
        self.mm.load(Ordering::Relaxed) as f64 * 1e-3
    }

    /// Has its waves lift all of it by `height` metres.
    pub fn lift(&self, height: f64) {
        self.wave.store((height * 1000.0) as i64, Ordering::Relaxed);
    }

    fn pool(&self) -> Pool {
        Pool {
            object: Entity::DANGLING,
            liquid: Liquid::named("brine"),
            surface: Surface::Flat(self.level()),
            basin: None,
            flow: self.flow,
            density: 1000.0,
        }
    }
}

impl Waves for Lake {
    fn highest(&self) -> f64 {
        10.0
    }

    fn read(&self, _: &[(DVec3, f64)], lifts: &mut [Lift]) {
        lifts.fill(Lift {
            height: self.wave.load(Ordering::Relaxed) as f64 * 1e-3,
            flow: DVec3::ZERO,
        });
    }
}

pulsar_world_registry::inventory::submit! {
    WavesRegistration {
        origin: env!("CARGO_PKG_NAME"),
        name: "test.lake",
        waves: |world, out| {
            let lakes = world.query::<&Lake>();
            out.extend(lakes.map(|(_, lake)| Swell {
                on: lake.pool(),
                waves: Arc::new(lake.clone()),
            }));
        },
    }
}

impl LiveLiquid for Lake {
    fn is_near(&self, _: DVec3, _: f64) -> bool {
        true
    }

    fn read(&self, points: &[DVec3], wet: &mut [Option<Wet>]) {
        for (p, wet) in points.iter().zip(wet) {
            *wet = self.pool().at(*p);
        }
    }

    fn make_room(&self, _: Vec<Solid>) {}
}

pulsar_world_registry::inventory::submit! {
    LiquidsRegistration {
        origin: env!("CARGO_PKG_NAME"),
        name: "test.lake",
        liquids: |world, out| {
            for (_, lake) in world.query::<&Lake>() {
                if lake.moves {
                    out.live.push(Arc::new(lake.clone()));
                } else {
                    out.still.push(lake.pool());
                }
            }
        },
    }
}
