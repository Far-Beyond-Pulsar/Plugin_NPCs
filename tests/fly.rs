//! NPCs that fly go over and round what is in their way, keep clear of each
//! other, and need no navmesh.

mod game;

use std::sync::atomic::Ordering;

use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Movement, Status};
use pulsar_scene_model::Transform;
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scenedb::Entity;

fn bird() -> NavAgentComponent {
    NavAgentComponent {
        movement: Movement::Flying,
        walk_speed: 6.0,
        ..NavAgentComponent::default()
    }
}

fn send(game: &mut Game, agent: Entity, goal: DVec3) {
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
}

/// Frames until `agent` is not on its way any more, `seconds` at most.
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

/// A wall 3 m high, right across the way.
const WALL: [f64; 4] = [-1.0, -60.0, 1.0, 60.0];

fn sky(walls: &[[f64; 4]]) -> Game {
    let game = Game::with_walls(walls);
    game.field.load();
    game
}

#[test]
fn a_bird_flies_over_a_wall_and_lands_where_it_was_sent() {
    let mut game = sky(&[WALL]);
    let (object, agent) = game.object(DVec3::new(-20.0, 0.5, 3.0), bird());
    let goal = DVec3::new(20.0, 0.5, -3.0);
    send(&mut game, agent, goal);
    let (mut highest, mut frames, mut steepest) = (0.0_f64, 0, 0.0_f32);
    let status = until_there(&mut game, agent, 20.0, |game| {
        let at = game.at(object);
        frames += 1;
        highest = highest.max(at.y);
        assert!(
            at.x.abs() > 1.3 || at.y > 2.95,
            "it is in the wall, at {at}"
        );
        assert!(at.y > -0.05, "it is in the ground, at {at}");
        let turn = game.world.get::<Transform>(object).unwrap().load().rotation;
        steepest = steepest.max(turn[0].abs());
    });
    assert_eq!(status, Status::Arrived);
    assert!(game.at(object).distance(goal) < 0.5, "{}", game.at(object));
    assert!((3.0..5.0).contains(&highest), "{highest}");
    assert!(
        (5.0..=30.01).contains(&steepest),
        "its nose goes up and down: {steepest}"
    );
    // Hardly longer than the way takes at its speed.
    let seconds = frames as f32 * FRAME;
    assert!(seconds < 41.5 / 6.0 + 1.5, "{seconds} s");

    // It stays where it is, level, and does not fall.
    for _ in 0..60 {
        game.frame();
    }
    let there = game.at(object);
    for _ in 0..60 {
        game.frame();
    }
    assert_eq!(game.at(object), there);
    let turn = game.world.get::<Transform>(object).unwrap().load().rotation;
    assert_eq!((turn[0], turn[2]), (0.0, 0.0));
}

#[test]
fn one_waits_for_ground_that_is_still_loading() {
    let mut game = Game::with_walls(&[WALL]);
    let start = DVec3::new(-8.0, 1.0, 0.0);
    let (object, agent) = game.object(start, bird());
    send(&mut game, agent, DVec3::new(8.0, 1.0, 0.0));
    let status = until_there(&mut game, agent, 1.0, |_| {});
    assert_eq!((status, game.at(object)), (Status::Moving, start));
    game.field.load();
    let status = until_there(&mut game, agent, 10.0, |_| {});
    assert_eq!(status, Status::Arrived);
}

#[test]
fn open_space_whose_job_panicked_is_built_again() {
    let mut game = sky(&[WALL]);
    game.field.breaks.store(true, Ordering::Relaxed);
    let (_, agent) = game.object(DVec3::new(-8.0, 1.0, 0.0), bird());
    send(&mut game, agent, DVec3::new(8.0, 1.0, 0.0));
    let status = until_there(&mut game, agent, 15.0, |_| {});
    assert!(!game.field.breaks.load(Ordering::Relaxed), "a job panicked");
    assert_eq!(status, Status::Arrived);
}

#[test]
fn there_is_no_room_in_the_ground_until_it_is_dug() {
    let mut game = sky(&[]);
    let (object, agent) = game.object(DVec3::new(-15.0, 2.0, 0.0), bird());
    let goal = DVec3::new(0.0, -8.0, 0.0);
    send(&mut game, agent, goal);
    let Status::Failed(why) = until_there(&mut game, agent, 5.0, |_| {}) else {
        panic!("it went into the ground");
    };
    assert!(why.contains("no room"), "{why}");
    game.field.dig(DVec3::ZERO, 10.0);
    for _ in 0..60 {
        game.frame();
    }
    send(&mut game, agent, goal);
    let status = until_there(&mut game, agent, 10.0, |_| {});
    assert_eq!(status, Status::Arrived);
    assert!(game.at(object).distance(goal) < 0.5, "{}", game.at(object));
}

#[test]
fn a_flock_changes_sides_and_nobody_flies_through_another() {
    let mut game = sky(&[WALL]);
    let place = |n: u32, side: f64| {
        let (row, column) = (f64::from(n / 6), f64::from(n % 6));
        DVec3::new(side * (12.0 + row * 2.5), 1.0 + row, column * 2.5 - 7.5)
    };
    let mut birds = Vec::new();
    for n in 0..24 {
        for side in [-1.0, 1.0] {
            let (object, agent) = game.object(place(n, side), bird());
            birds.push((object, agent, place(n, -side)));
        }
    }
    for &(_, agent, goal) in &birds {
        send(&mut game, agent, goal);
    }
    // How far each was from its goal when it said that it is there: who comes
    // later may move it.
    let mut off = vec![f64::INFINITY; birds.len()];
    let mut nearest = f64::INFINITY;
    for _ in 0..(20.0 / FRAME) as usize {
        game.frame();
        let at: Vec<DVec3> = birds.iter().map(|bird| game.at(bird.0)).collect();
        for (n, one) in at.iter().enumerate() {
            for other in &at[..n] {
                nearest = nearest.min(one.distance(*other));
            }
        }
        for (off, &(object, agent, goal)) in off.iter_mut().zip(&birds) {
            if off.is_infinite() && agent::status(&game.world, agent) == Status::Arrived {
                *off = game.at(object).distance(goal);
            }
        }
        if off.iter().all(|off| off.is_finite()) {
            break;
        }
    }
    // Whoever finds another in its place stays before it.
    assert!(off.iter().all(|&off| off < 1.75), "{off:?}");
    // Each is 1.8 m high.
    assert!(nearest > 1.4, "{nearest}");
}

#[test]
fn a_guard_in_the_air_goes_back_to_its_place() {
    let mut game = sky(&[]);
    let post = DVec3::new(0.0, 6.0, 0.0);
    let guard = NavAgentComponent {
        returns_to_place: true,
        ..bird()
    };
    let (object, _) = game.object(post, guard);
    // One that does not get out of its way goes right through its place.
    let rude = NavAgentComponent {
        avoids_others: false,
        ..bird()
    };
    let (_, rude) = game.object(DVec3::new(-15.0, 6.0, 0.0), rude);
    for _ in 0..30 {
        game.frame();
    }
    send(&mut game, rude, DVec3::new(15.0, 6.0, 0.0));
    let mut furthest = 0.0_f64;
    let status = until_there(&mut game, rude, 10.0, |game| {
        furthest = furthest.max(game.at(object).distance(post));
    });
    assert_eq!(status, Status::Arrived);
    assert!(furthest > 0.8, "it made way: {furthest}");
    for _ in 0..(4.0 / FRAME) as usize {
        game.frame();
    }
    assert!(game.at(object).distance(post) < 0.45, "{}", game.at(object));
}

#[test]
fn it_can_be_told_to_walk_and_to_fly_again() {
    let mut game = Game::new(48.0, &[WALL]);
    game.field.load();
    game.settle();
    let (object, agent) = game.object(DVec3::new(-10.0, 0.0, 0.0), NavAgentComponent::default());
    send(&mut game, agent, DVec3::new(-6.0, 0.0, 0.0));
    assert_eq!(until_there(&mut game, agent, 10.0, |_| {}), Status::Arrived);
    game.world.insert(agent, bird());
    send(&mut game, agent, DVec3::new(10.0, 0.0, 0.0));
    assert_eq!(until_there(&mut game, agent, 10.0, |_| {}), Status::Arrived);
    assert!(game.at(object).distance(DVec3::new(10.0, 0.0, 0.0)) < 0.6);
    game.world.insert(agent, NavAgentComponent::default());
    send(&mut game, agent, DVec3::new(15.0, 0.0, 0.0));
    let status = until_there(&mut game, agent, 10.0, |game| {
        assert!(game.at(object).y < 0.6);
    });
    assert_eq!(status, Status::Arrived);
}

#[test]
fn one_with_a_character_says_that_it_walks() {
    let mut game = sky(&[]);
    let (object, agent) = game.object(DVec3::new(0.0, 2.0, 0.0), bird());
    let character = NewInstance::new(character_api::Character::CLASS);
    attachments::spawn_instance(&mut game.world, object, character).unwrap();
    send(&mut game, agent, DVec3::new(9.0, 2.0, 0.0));
    let Status::Failed(why) = until_there(&mut game, agent, 1.0, |_| {}) else {
        panic!("it flew");
    };
    assert!(why.contains("Character"), "{why}");
}

/// What a thousand cost that fly over a town of 400 blocks, low between them
/// and high over them, for ever.
/// `cargo test --release -p npcs_plugin --test fly -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn a_thousand() {
    let walls: Vec<[f64; 4]> = (0..400)
        .map(|n| {
            let (x, z) = (
                f64::from(n % 20) * 20.0 - 200.0,
                f64::from(n / 20) * 20.0 - 200.0,
            );
            [x, z, x + 10.0, z + 10.0]
        })
        .collect();
    let mut game = sky(&walls);
    let mut seed = 7_u32;
    let mut number = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1 << 24)
    };
    let mut place = || {
        // In a street.
        let street = |n: f64| (n * 20.0).floor() * 20.0 - 195.0 + 10.0;
        let height = 0.5 + number() * 5.0;
        DVec3::new(street(number()), height, number() * 400.0 - 200.0)
    };
    let birds: Vec<(Entity, Entity)> = (0..1000)
        .map(|_| {
            let at = place();
            game.object(at, bird())
        })
        .collect();
    let mut took = Vec::new();
    let mut failed = 0;
    for frame in 0..1200 {
        for &(_, agent) in &birds {
            let status = agent::status(&game.world, agent);
            failed += u32::from(matches!(status, Status::Failed(_)));
            if status != Status::Moving {
                let goal = place();
                send(&mut game, agent, goal);
            }
        }
        let started = std::time::Instant::now();
        game.step();
        if frame >= 300 {
            took.push(started.elapsed().as_secs_f64() * 1e3);
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    took.sort_by(f64::total_cmp);
    let share = |share: f64| took[(took.len() as f64 * share) as usize];
    println!(
        "a frame of 1,000 that fly: half {:.2} ms, 95% {:.2} ms, 99% {:.2} ms; {failed} failed",
        share(0.5),
        share(0.95),
        share(0.99)
    );
}
