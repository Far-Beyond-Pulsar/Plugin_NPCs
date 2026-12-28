//! Crowds that meet, and what a very large one costs.

mod game;

use std::time::{Duration, Instant};

use engine_state::settings::{NS_PROJECT, global_config};
use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::budget;
use pulsar_scenedb::{AssetViewer, Entity};

/// From 0 to 1, the same every time.
fn numbers() -> impl FnMut() -> f64 {
    let mut state = 7u64;
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    }
}

/// Send everyone from its place to its goal, and walk on for at most `seconds`:
/// how long it took, and how close two of them came.
fn cross(walls: &[[f64; 4]], ends: &[(DVec3, DVec3)], seconds: f32) -> (f32, f64) {
    let mut game = Game::new(48.0, walls);
    game.field.load();
    game.settle();
    let all: Vec<(Entity, Entity)> = ends
        .iter()
        .map(|&(from, _)| game.object(from, NavAgentComponent::default()))
        .collect();
    for (&(_, agent), &(_, to)) in all.iter().zip(ends) {
        agent::move_to(&mut game.world, agent, Goal::Point(to)).unwrap();
    }
    let (mut closest, mut took) = (f64::MAX, 0.0);
    let mut nearest = vec![f64::MAX; all.len()];
    while all
        .iter()
        .any(|&(_, agent)| agent::status(&game.world, agent) == Status::Moving)
    {
        agent::drive(&mut game.world, FRAME);
        took += FRAME;
        assert!(
            took < seconds,
            "some are still on their way after {seconds} s"
        );
        let places: Vec<DVec3> = all.iter().map(|&(object, _)| game.at(object)).collect();
        for (index, place) in places.iter().enumerate() {
            let others = places[..index].iter().map(|other| other.distance(*place));
            closest = others.fold(closest, f64::min);
            nearest[index] = nearest[index].min(place.distance(ends[index].1));
        }
    }
    // Whoever stands there is pushed aside by those who pass, and whoever finds
    // it taken stops beside it.
    for (&(_, agent), nearest) in all.iter().zip(nearest) {
        assert_eq!(agent::status(&game.world, agent), Status::Arrived);
        assert!(nearest < 1.65, "came no nearer than {nearest} m");
    }
    (took, closest)
}

/// Rows of people on both sides, each to its place on the other side.
fn both_ways(columns: i32, rows: i32, apart: f64) -> Vec<(DVec3, DVec3)> {
    let spot = |side: f64, column: i32, row: i32| {
        let z = (f64::from(row) - f64::from(rows - 1) / 2.0) * apart;
        DVec3::new(side * (6.0 + f64::from(column) * 1.4), 0.0, z)
    };
    let all = (0..columns).flat_map(|column| (0..rows).map(move |row| (column, row)));
    all.flat_map(|(column, row)| {
        let (west, east) = (spot(-1.0, column, row), spot(1.0, column, row));
        [(west, east), (east, west)]
    })
    .collect()
}

#[test]
fn sixty_pass_each_other_in_a_corridor() {
    let walls = [[-24.0, -5.0, 24.0, -2.5], [-24.0, 2.5, 24.0, 5.0]];
    let (took, closest) = cross(&walls, &both_ways(10, 3, 1.3), 60.0);
    println!("{took:.1} s, closest {closest:.2} m");
    assert!(closest > 0.3, "walked through each other: {closest} m");
}

#[test]
fn forty_pass_each_other_in_a_door() {
    let walls = [[-0.3, -24.0, 0.3, -1.2], [-0.3, 1.2, 0.3, 24.0]];
    let (took, closest) = cross(&walls, &both_ways(4, 5, 1.5), 60.0);
    println!("{took:.1} s, closest {closest:.2} m");
    assert!(closest > 0.3, "walked through each other: {closest} m");
}

#[test]
fn a_crowd_far_from_the_player_arrives_as_soon_as_one_beside_them() {
    budget::take_the_time_it_needs();
    let arrive = |eye: f64| {
        let mut game = Game::new(160.0, &[]);
        game.field.load();
        game.settle();
        game.world.set_asset_viewer(AssetViewer {
            eye: [eye, 2.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            tan_half_fov: [1.0, 1.0],
        });
        let agents: Vec<(Entity, Entity, DVec3)> = (0..625)
            .map(|n| {
                let at = DVec3::new(f64::from(n % 25), 0.0, f64::from(n / 25)) * 4.0;
                let at = at - DVec3::new(48.0, 0.0, 48.0);
                let (object, agent) = game.object(at, NavAgentComponent::default());
                let to = at + DVec3::new(0.0, 0.0, 12.0);
                agent::move_to(&mut game.world, agent, Goal::Point(to)).unwrap();
                (object, agent, to)
            })
            .collect();
        let mut frames = 0;
        let mut moves = 0;
        let mut before = Vec::new();
        while agents
            .iter()
            .any(|&(_, agent, _)| agent::status(&game.world, agent) == Status::Moving)
        {
            agent::drive(&mut game.world, FRAME);
            let now: Vec<DVec3> = agents.iter().map(|a| game.at(a.0)).collect();
            moves += now.iter().zip(&before).filter(|(a, b)| a != b).count();
            before = now;
            frames += 1;
            assert!(frames < 1800, "somebody never arrives");
        }
        for &(object, agent, to) in &agents {
            assert_eq!(agent::status(&game.world, agent), Status::Arrived);
            let off = game.at(object).distance(to);
            assert!(off < 1.0, "{off} m from where it was sent");
        }
        (f64::from(frames) * f64::from(FRAME), moves)
    };
    let (near, all) = arrive(0.0);
    let (far, few) = arrive(3000.0);
    println!("{near:.1} s in {all} steps beside the player, {far:.1} s in {few} far off");
    assert!((near - far).abs() < 1.0, "{near:.1} s and {far:.1} s");
    assert!(few * 5 < all, "{few} of {all} steps");
}

#[test]
fn fifty_clear_a_door_however_they_come_to_it() {
    let walls = [[-0.3, -24.0, 0.3, -1.2], [-0.3, 1.2, 0.3, 24.0]];
    let mut any = numbers();
    for apart in [0.9, 1.0, 1.1, 1.2, 1.3, 1.5] {
        let mut ends = both_ways(5, 5, apart);
        for (from, _) in &mut ends {
            *from += DVec3::new(any() - 0.5, 0.0, any() - 0.5) * 0.2;
        }
        let (took, closest) = cross(&walls, &ends, 60.0);
        println!("{apart} m apart: {took:.1} s, closest {closest:.2} m");
        // The last walk ten metres on from the door.
        assert!(took < 45.0, "{took} s from {apart} m apart");
        assert!(closest > 0.3, "walked through each other: {closest} m");
    }
}

/// What a frame costs with ten thousand on their way.
/// `cargo test --release -p npcs_plugin --test crowd -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, for a release build"]
fn ten_thousand() {
    let mut game = Game::new(320.0, &[]);
    game.field.load();
    game.settle();
    let mut any = numbers();
    let mut place = || DVec3::new(any() * 300.0 - 150.0, 0.0, any() * 300.0 - 150.0);
    let agents: Vec<Entity> = (0..10_000)
        .map(|_| game.object(place(), NavAgentComponent::default()).1)
        .collect();
    for &agent in &agents {
        agent::move_to(&mut game.world, agent, Goal::Point(place())).unwrap();
    }
    let started = Instant::now();
    let waits = |game: &Game, agent: &Entity| {
        agent::status(&game.world, *agent) == Status::Moving
            && agent::ahead(&game.world, *agent).is_empty()
    };
    let mut frames = 0;
    while agents.iter().any(|agent| waits(&game, agent)) {
        agent::drive(&mut game.world, FRAME);
        frames += 1;
    }
    println!(
        "all have a way after {frames} frames, {:?}",
        started.elapsed()
    );
    budget::register(global_config());
    // As they are where nobody looks, then with someone in the middle.
    measure(&mut game, "all of them");
    game.world.set_asset_viewer(AssetViewer {
        eye: [0.0, 2.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        tan_half_fov: [1.0, 1.0],
    });
    for ms in [16.0, 4.0, 1.0] {
        let settings = global_config().owner_handle(NS_PROJECT, budget::OWNER);
        settings.unwrap().set(budget::FRAME_MS, ms).unwrap();
        for _ in 0..120 {
            agent::drive(&mut game.world, FRAME);
        }
        measure(&mut game, &format!("with {ms} ms for NPCs"));
    }
}

fn measure(game: &mut Game, what: &str) {
    let mut took: Vec<Duration> = (0..120)
        .map(|_| {
            let started = Instant::now();
            agent::drive(&mut game.world, FRAME);
            started.elapsed()
        })
        .collect();
    took.sort();
    println!("{what}: median {:?}, most {:?}", took[60], took[119]);
}
