//! NPCs that walk into water, swim where they cannot stand, and walk out.

#[path = "game/lake.rs"]
mod lake;

mod game;

use std::time::{Duration, Instant};

use game::{FRAME, Game};
use glam::DVec3;
use lake::Lake;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::spots::{self, Want};
use npcs_plugin::npcs_component::{NavAgentComponent, NavmeshComponent};
use pulsar_scenedb::Entity;

/// How deep one who floats has their feet: 0.7 of 1.8 m.
const DEEP: f64 = 1.26;
/// The navmesh is as exact as this on a slope, metres.
const NEAR: f64 = 0.2;
const SPEED: f64 = 3.0;

/// A bowl 5 m deep with shores that can be walked, 36 m across, filled up to
/// 0.5 m under the ground, in a valley too narrow to walk round it.
fn valley(moves: bool) -> (Game, Lake) {
    let sides = [[-40.0, -40.0, 40.0, -8.0], [-40.0, 8.0, 40.0, 40.0]];
    let mut game = Game::with_walls(&sides);
    game.field.load();
    game.field.dig(DVec3::new(0.0, 30.0, 0.0), 35.0);
    let lake = Lake::fill(&mut game.world, -0.5, moves);
    let navmesh = NavmeshComponent {
        size: [70.0, 20.0, 40.0],
        ..NavmeshComponent::default()
    };
    game.object(DVec3::ZERO, navmesh);
    game.settle();
    (game, lake)
}

fn bed(at: DVec3) -> f64 {
    let aside = at.x.hypot(at.z);
    (30.0 - (35.0_f64.powi(2) - aside * aside).max(0.0).sqrt()).min(0.0)
}

fn person() -> NavAgentComponent {
    NavAgentComponent {
        walk_speed: SPEED as f32,
        ..NavAgentComponent::default()
    }
}

fn send(game: &mut Game, agent: Entity, goal: DVec3) {
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
}

/// Frames until `agent` is there or gave up.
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

#[test]
fn it_walks_in_swims_across_and_walks_out() {
    let (mut game, lake) = valley(false);
    let (object, agent) = game.object(DVec3::new(-25.0, 0.0, 0.0), person());
    let goal = DVec3::new(25.0, 0.0, 0.0);
    send(&mut game, agent, goal);
    let (mut turns, mut swam) = (Vec::new(), false);
    let mut before = game.at(object);
    let (mut slowest, mut fastest) = (f64::INFINITY, 0.0_f64);
    let status = until_there(&mut game, agent, 60.0, |game| {
        let at = game.at(object);
        let floats = lake.level() - DEEP;
        let floor = bed(at).max(floats);
        assert!(
            (at.y - floor).abs() < NEAR,
            "{at}, the ground is at {floor}"
        );
        let swims = agent::swims(&game.world, agent);
        if swims != swam {
            turns.push(at);
            swam = swims;
        }
        let speed = at.distance(before) / f64::from(FRAME);
        if at.x.abs() < 10.0 {
            assert!(swims, "{at}");
            assert!((at.y - floats).abs() < 0.01, "{at}, it floats at {floats}");
            fastest = fastest.max(speed);
            slowest = slowest.min(speed);
        }
        before = at;
    });
    assert_eq!(status, Status::Arrived);
    assert!(game.at(object).distance(goal) < 0.5);
    let [into, out] = turns[..] else {
        panic!("it changed at {turns:?}");
    };
    // Where the water is as deep as it floats.
    for at in [into, out] {
        assert!((bed(at) - lake.level() + DEEP).abs() < 0.4, "{at}");
    }
    assert!((0.9..1.1).contains(&slowest), "{slowest}");
    assert!((0.9..1.1).contains(&fastest), "{fastest}");
}

#[test]
fn it_goes_up_and_down_with_a_surface_that_moves() {
    let (mut game, lake) = valley(true);
    let (object, agent) = game.object(DVec3::new(-25.0, 0.0, 0.0), person());
    send(&mut game, agent, DVec3::new(0.0, -1.7, 0.0));
    assert_eq!(until_there(&mut game, agent, 60.0, |_| {}), Status::Arrived);
    let floats = |game: &Game, lake: &Lake| game.at(object).y - (lake.level() - DEEP);
    assert!(floats(&game, &lake).abs() < 0.01);
    // Waves.
    let mut furthest = 0.0_f64;
    for frame in 0..180 {
        let time = f64::from(frame) * f64::from(FRAME);
        lake.set(-0.5 + 0.3 * (time * 2.0).sin());
        game.frame();
        furthest = furthest.max(floats(&game, &lake).abs());
    }
    assert!(furthest < 0.05, "{furthest}");
    // It runs dry, at 0.5 m/s.
    let mut lowest = f64::INFINITY;
    for frame in 0..(20.0 / FRAME) as i32 {
        let level = -0.5 - 0.5 * f64::from(frame) * f64::from(FRAME);
        lake.set(level.max(-6.0));
        game.frame();
        lowest = lowest.min(game.at(object).y);
    }
    let at = game.at(object);
    assert!(!agent::swims(&game.world, agent), "{at}");
    assert!((at.y - bed(at)).abs() < NEAR, "{at}");
    assert!(lowest > bed(at) - NEAR, "{lowest}");
    // And walks home over the bed.
    send(&mut game, agent, DVec3::new(-25.0, 0.0, 0.0));
    let status = until_there(&mut game, agent, 30.0, |game| {
        assert!(!agent::swims(&game.world, agent));
    });
    assert_eq!(status, Status::Arrived);
}

#[test]
fn a_surface_that_falls_takes_nobody_through_the_bed() {
    let (mut game, lake) = valley(true);
    let (object, agent) = game.object(DVec3::new(-25.0, 0.0, 0.0), person());
    send(&mut game, agent, DVec3::new(0.0, -1.7, 0.0));
    assert_eq!(until_there(&mut game, agent, 60.0, |_| {}), Status::Arrived);
    // Until one swims by a hand's breadth, and stands in every trough. The
    // navmesh looks at water that moves every few seconds.
    for frame in 0..(14.0 / FRAME) as usize {
        let level = -0.5 - 0.5 * frame as f64 * f64::from(FRAME);
        lake.set(level.max(-3.65));
        game.frame();
    }
    assert!(agent::swims(&game.world, agent), "{}", game.at(object));
    let mut lowest = f64::INFINITY;
    let mut highest = f64::NEG_INFINITY;
    for frame in 0..(8.0 / FRAME) as usize {
        let time = f64::from(frame as u32) * f64::from(FRAME);
        lake.set(-3.65 + 0.6 * (time * 3.0).sin());
        game.frame();
        let at = game.at(object);
        lowest = lowest.min(at.y - bed(at));
        highest = highest.max(at.y - bed(at));
    }
    assert!(lowest > -0.1, "{lowest}");
    assert!(highest > 0.5, "it goes up with the crests: {highest}");
}

#[test]
fn a_trough_takes_one_down_as_far_as_the_bed() {
    let (mut game, lake) = valley(false);
    let (object, agent) = game.object(DVec3::new(-25.0, 0.0, 0.0), person());
    send(&mut game, agent, DVec3::new(0.0, -1.7, 0.0));
    assert_eq!(until_there(&mut game, agent, 60.0, |_| {}), Status::Arrived);
    // The bed is 3.2 m under the feet of one that floats at rest.
    let (mut lowest, mut stood) = (f64::INFINITY, 0);
    for frame in 0..(13.0 / FRAME) as u32 {
        let lift = 4.0 * (f64::from(frame) * f64::from(FRAME) * 0.5).sin();
        lake.lift(lift);
        game.frame();
        let at = game.at(object);
        let floats = lake.level() + lift - DEEP;
        let wanted = floats.max(bed(at));
        assert!((at.y - wanted).abs() < 0.1, "{at}, wanted {wanted}");
        assert!(agent::swims(&game.world, agent));
        lowest = lowest.min(floats);
        stood += u32::from(floats < bed(at));
    }
    assert!(lowest < -5.7 && stood > 60, "{lowest}, {stood}");
    // And it still finds its way from there.
    lake.lift(0.0);
    send(&mut game, agent, DVec3::new(-25.0, 0.0, 0.0));
    let status = until_there(&mut game, agent, 60.0, |_| {});
    assert_eq!(status, Status::Arrived);
}

#[test]
fn the_navmesh_follows_a_lake_that_rises() {
    let (mut game, lake) = valley(false);
    let ends = [DVec3::new(-25.0, 0.0, 0.0), DVec3::new(25.0, 0.0, 0.0)];
    let along = |game: &Game, high: f64| {
        let navigation = npcs_plugin::npcs_component::navigation::of(&game.world).unwrap();
        let navigation = navigation.read();
        let body = navigation.body("").unwrap();
        let at = DVec3::new(0.0, high, 0.0);
        let place = body.nearest(at, 0.5, 8.0).unwrap();
        (body.place(place).y, body.is_swum(place))
    };
    let (high, swims) = along(&game, -2.0);
    assert!(swims && (high + 0.5 + DEEP).abs() < NEAR, "{high}");
    // The navmesh is built again in a job, which a busy machine finishes late.
    let until = |game: &mut Game, wanted: &dyn Fn(f64, bool) -> bool| {
        let give_up = Instant::now() + Duration::from_secs(30);
        loop {
            game.frame();
            game.settle();
            let (high, swims) = along(game, -2.0);
            if wanted(high, swims) {
                return;
            }
            assert!(Instant::now() < give_up, "{high}, swimming: {swims}");
        }
    };
    lake.set(-6.0);
    until(&mut game, &|high, swims| {
        !swims && (high + 5.0).abs() < NEAR
    });
    assert!(game.route(ends[0], ends[1]).is_some());
    lake.set(-1.0);
    until(&mut game, &|high, swims| {
        swims && (high + 1.0 + DEEP).abs() < NEAR
    });
}

#[test]
fn nobody_goes_for_a_swim_unasked() {
    let (mut game, _) = valley(false);
    let shore = DVec3::new(-16.0, bed(DVec3::new(-16.0, 0.0, 0.0)), 0.0);
    let (object, agent) = game.object(shore, person());
    game.frame();
    let find = |game: &Game, around: DVec3, seed: &mut u64| {
        let known = game.world.get::<NavAgentComponent>(agent).unwrap();
        spots::find(&game.world, object, known, around, 12.0, Want::Any, seed)
    };
    let mut seed = 7;
    let mut found = 0;
    for _ in 0..200 {
        if let Ok(at) = find(&game, shore, &mut seed) {
            found += 1;
            assert!(bed(at) > -0.5 - DEEP - NEAR, "{at}");
        }
    }
    assert!(found > 150, "{found}");
    // Who swims already goes on.
    let middle = DVec3::new(0.0, -1.76, 0.0);
    let (object, agent) = game.object(middle, person());
    let known = game.world.get::<NavAgentComponent>(agent).unwrap();
    let at = spots::find(
        &game.world,
        object,
        known,
        middle,
        5.0,
        Want::Any,
        &mut seed,
    );
    assert!(at.is_ok(), "{at:?}");
}

#[test]
fn two_crowds_cross_through_each_other() {
    let (mut game, lake) = valley(false);
    let place = |n: i32, side: f64| {
        let (row, column) = (f64::from(n / 8), f64::from(n % 8));
        DVec3::new(side * (22.0 + row * 1.5), 0.0, column * 1.5 - 5.25)
    };
    let mut all = Vec::new();
    for n in 0..32 {
        for side in [-1.0, 1.0] {
            let (object, agent) = game.object(place(n, side), person());
            all.push((object, agent, place(n, -side)));
        }
    }
    for &(_, agent, goal) in &all {
        send(&mut game, agent, goal);
    }
    let mut most = 0;
    for _ in 0..(90.0 / FRAME) as usize {
        game.frame();
        let swim = all.iter().filter(|one| agent::swims(&game.world, one.1));
        most = most.max(swim.count());
        for one in &all {
            let at = game.at(one.0);
            let floor = bed(at).max(lake.level() - DEEP);
            assert!((at.y - floor).abs() < NEAR + 0.1, "{at}, {floor}");
        }
        let mut all = all.iter().map(|one| agent::status(&game.world, one.1));
        if all.all(|status| status != Status::Moving) {
            break;
        }
    }
    assert!(most > 40, "{most}");
    for &(object, agent, goal) in &all {
        let status = agent::status(&game.world, agent);
        assert_eq!(status, Status::Arrived, "at {}, to {goal}", game.at(object));
    }
}

/// What a frame costs with ten thousand on their way, on land and in water
/// that lies still and that moves, and what the navmesh costs there:
/// `cargo test --release -p npcs_plugin --test wade -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn ten_thousand_in_the_water() {
    for (title, level, moves) in [
        ("on land", -9.0, false),
        ("in still water", 2.0, false),
        ("in water that moves", 2.0, true),
    ] {
        let mut game = Game::without_navmesh();
        game.field.load();
        let lake = Lake::fill(&mut game.world, level, moves);
        let navmesh = NavmeshComponent {
            size: [320.0, 20.0, 320.0],
            ..NavmeshComponent::default()
        };
        game.object(DVec3::ZERO, navmesh);
        let started = std::time::Instant::now();
        game.settle();
        let built = started.elapsed();
        let mut seed = 3;
        let mut any = || f64::from(random(&mut seed)) * 300.0 - 150.0;
        let high = (level - DEEP).max(0.0);
        let agents: Vec<Entity> = (0..10_000)
            .map(|_| game.object(DVec3::new(any(), high, any()), person()).1)
            .collect();
        for &agent in &agents {
            send(&mut game, agent, DVec3::new(any(), high, any()));
        }
        // Until all have a way.
        for _ in 0..600 {
            game.step();
        }
        let mut frames = Vec::new();
        for frame in 0..300 {
            if moves {
                lake.set(level + 0.3 * (f64::from(frame) * 0.05).sin());
            }
            let started = std::time::Instant::now();
            game.step();
            frames.push(started.elapsed());
        }
        frames.sort();
        let swim = agents.iter().filter(|&&one| agent::swims(&game.world, one));
        println!(
            "{title}: navmesh in {built:.1?}, {} swim, a frame takes {:.2?}, one in 20 {:.2?} or more",
            swim.count(),
            frames[150],
            frames[285],
        );
    }
}

fn random(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    (*state >> 8) as f32 / 16_777_216.0
}

/// Seconds that somebody takes across, in a current.
fn crosses(flow: DVec3) -> f64 {
    let (mut game, mut lake) = valley(false);
    lake.flow = flow;
    for (_, there) in game.world.query_mut::<&mut Lake>() {
        *there = lake.clone();
    }
    let (_, agent) = game.object(DVec3::new(-22.0, 0.0, 0.0), person());
    send(&mut game, agent, DVec3::new(22.0, 0.0, 0.0));
    let mut frames = 0;
    let status = until_there(&mut game, agent, 90.0, |_| frames += 1);
    assert_eq!(status, Status::Arrived, "{flow}");
    f64::from(frames) * f64::from(FRAME)
}

#[test]
fn a_current_carries_whoever_swims_at_the_surface() {
    // They swim at 1 m/s.
    let still = crosses(DVec3::ZERO);
    let (down, up) = (crosses(DVec3::X), crosses(DVec3::NEG_X * 0.5));
    assert!(down < still * 0.8, "{down} down, {still} without");
    assert!(up > still * 1.3, "{up} up, {still} without");
}
