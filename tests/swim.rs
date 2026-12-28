//! NPCs that swim stay in the liquid they are in, over and round what is on its
//! floor.

mod game;

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Movement, Status};
use pulsar_liquids::{Liquid, LiquidsRegistration, LiveLiquid, Pool, Solid, Surface, Wet};
use pulsar_scenedb::Entity;

/// The liquid of a test: a level at `mm` millimetres, still or simulated.
#[derive(Clone)]
struct Lake {
    mm: Arc<AtomicI64>,
    moves: bool,
}

impl Lake {
    fn pool(&self) -> Pool {
        Pool {
            object: Entity::DANGLING,
            liquid: Liquid::named("brine"),
            surface: Surface::Flat(self.mm.load(Ordering::Relaxed) as f64 * 1e-3),
            basin: None,
            flow: DVec3::ZERO,
            density: 1000.0,
        }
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

/// How high a fish is, from where its object is, its lowest point.
const HIGH: f64 = 1.8;

/// Two bowls 10 m deep with a ridge between them that comes up to 4.4 m, full
/// up to 0.5 m under the ground.
fn lake(moves: bool) -> (Game, Lake) {
    let mut game = Game::without_navmesh();
    game.field.load();
    for x in [-9.0, 9.0] {
        game.field.dig(DVec3::new(x, 0.0, 0.0), 10.0);
    }
    let lake = Lake {
        mm: Arc::new(AtomicI64::new(-500)),
        moves,
    };
    let entity = game.world.spawn();
    game.world.insert(entity, lake.clone());
    (game, lake)
}

fn fish() -> NavAgentComponent {
    NavAgentComponent {
        movement: Movement::Swimming,
        walk_speed: 3.0,
        ..NavAgentComponent::default()
    }
}

fn send(game: &mut Game, agent: Entity, goal: DVec3) {
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
}

fn until_there(
    game: &mut Game,
    agent: Entity,
    seconds: f32,
    mut look: impl FnMut(&Game),
) -> Status {
    for _ in 0..(seconds / FRAME) as usize {
        game.frame();
        look(game);
        let status = agent::status(&game.world, agent);
        if status != Status::Moving {
            return status;
        }
    }
    Status::Moving
}

/// The floor of the lake.
fn floor(at: DVec3) -> f64 {
    let bowl = |x: f64| -(100.0 - (at.x - x).powi(2) - at.z.powi(2)).max(0.0).sqrt();
    bowl(-9.0).min(bowl(9.0))
}

#[test]
fn a_fish_goes_over_the_ridge_and_stays_under_water() {
    let (mut game, _) = lake(false);
    let (object, agent) = game.object(DVec3::new(-9.0, -9.0, 0.0), fish());
    let goal = DVec3::new(9.0, -9.0, 0.0);
    send(&mut game, agent, goal);
    let mut highest = f64::NEG_INFINITY;
    let status = until_there(&mut game, agent, 20.0, |game| {
        let at = game.at(object);
        highest = highest.max(at.y);
        assert!(at.y + HIGH < -0.45, "out of the water at {at}");
        assert!(at.y > floor(at) - 0.15, "in the floor at {at}");
    });
    assert_eq!(status, Status::Arrived);
    assert!(game.at(object).distance(goal) < 0.5, "{}", game.at(object));
    // The columns of ground beside its lowest place are that deep.
    assert!(highest > -4.7, "{highest}");
}

#[test]
fn it_cannot_go_on_land() {
    let (mut game, _) = lake(false);
    let start = DVec3::new(-9.0, -6.0, 0.0);
    let (object, agent) = game.object(start, fish());
    send(&mut game, agent, DVec3::new(-40.0, 1.0, 0.0));
    let status = until_there(&mut game, agent, 15.0, |_| {});
    assert!(matches!(status, Status::Failed(_)), "{status:?}");
    assert!(game.at(object).y + HIGH < -0.45);
    // One that lies on land does not swim there either.
    let (_, dry) = game.object(DVec3::new(-40.0, 0.0, 0.0), fish());
    send(&mut game, dry, start);
    let status = until_there(&mut game, dry, 5.0, |_| {});
    assert!(matches!(status, Status::Failed(_)), "{status:?}");
}

#[test]
fn it_comes_down_with_a_surface_that_sinks() {
    let (mut game, lake) = lake(true);
    let (object, agent) = game.object(DVec3::new(-9.0, -2.5, 0.0), fish());
    send(&mut game, agent, DVec3::new(-7.0, -2.5, 0.0));
    let status = until_there(&mut game, agent, 10.0, |_| {});
    assert_eq!(status, Status::Arrived);
    let high = game.at(object).y;
    for step in 0..240 {
        // 1 m/s.
        let level = -500 - step * 1000 / 60;
        lake.mm.store(level, Ordering::Relaxed);
        game.frame();
        let at = game.at(object);
        assert!(at.y + HIGH < level as f64 * 1e-3 + 0.05, "{at}, {level}");
    }
    assert!(game.at(object).y < high - 3.0);
}

#[test]
fn a_shoal_crosses_the_ridge_both_ways() {
    let (mut game, _) = lake(false);
    let place = |n: i32, side: f64| {
        let (row, column) = (f64::from(n / 3), f64::from(n % 3));
        DVec3::new(side * (8.0 + row * 2.0), -5.0 - row, column * 2.5 - 2.5)
    };
    let mut shoal = Vec::new();
    for n in 0..6 {
        for side in [-1.0, 1.0] {
            let (object, agent) = game.object(place(n, side), fish());
            shoal.push((object, agent, place(n, -side)));
        }
    }
    for &(_, agent, goal) in &shoal {
        send(&mut game, agent, goal);
    }
    let mut nearest = f64::INFINITY;
    for _ in 0..(25.0 / FRAME) as usize {
        game.frame();
        let at: Vec<DVec3> = shoal.iter().map(|fish| game.at(fish.0)).collect();
        for (n, one) in at.iter().enumerate() {
            assert!(one.y + HIGH < -0.45, "out of the water at {one}");
            for other in &at[..n] {
                nearest = nearest.min(one.distance(*other));
            }
        }
        let mut all = shoal.iter().map(|fish| agent::status(&game.world, fish.1));
        if all.all(|status| status == Status::Arrived) {
            break;
        }
    }
    for &(object, agent, goal) in &shoal {
        let at = game.at(object);
        let status = agent::status(&game.world, agent);
        assert_eq!(status, Status::Arrived, "at {at}, to {goal}");
    }
    assert!(nearest > 1.3, "{nearest}");
}
