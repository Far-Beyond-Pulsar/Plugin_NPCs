//! NPCs on ground that is dug under them while the game runs.

mod game;

use std::time::{Duration, Instant};

use game::Game;
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use pulsar_scenedb::Entity;

const WEST: DVec3 = DVec3::new(-20.0, 0.0, 0.0);
const EAST: DVec3 = DVec3::new(20.0, 0.0, 0.0);

#[test]
fn an_npc_walks_around_a_hole_dug_in_its_way() {
    let mut game = Game::new(60.0, &[]);
    let (npc, agent) = game.object(WEST, NavAgentComponent::default());
    // Sent off before there is any ground: it waits for it.
    agent::move_to(&mut game.world, agent, Goal::Point(EAST)).unwrap();
    for _ in 0..30 {
        game.frame();
    }
    assert_eq!(agent::status(&game.world, agent), Status::Moving);
    assert_eq!(game.at(npc), WEST);
    game.field.load();
    game.settle();
    assert!((game.route(WEST, EAST).unwrap() - 40.0).abs() < 0.1);

    while game.at(npc).x < -5.0 {
        game.frame();
    }
    let hole = DVec3::new(0.0, 0.0, 0.3);
    game.field.dig(hole, 3.0);
    game.longest = Duration::ZERO;
    let dug = Instant::now();
    let away = |p: DVec3| (p - hole).with_y(0.0).length();
    let turned = |game: &Game| agent::ahead(&game.world, agent).len() > 1;
    while !turned(&game) {
        assert!(dug.elapsed() < Duration::from_secs(5), "it walks on");
        game.frame();
    }
    let took = dug.elapsed();
    println!(
        "another way after {took:?}, the longest frame {:?}",
        game.longest
    );
    assert!(took < Duration::from_millis(500), "{took:?}");

    let mut closest = f64::INFINITY;
    let started = Instant::now();
    while agent::status(&game.world, agent) == Status::Moving {
        assert!(started.elapsed() < Duration::from_secs(40));
        game.frame();
        closest = closest.min(away(game.at(npc)));
    }
    assert_eq!(agent::status(&game.world, agent), Status::Arrived);
    assert!(game.at(npc).distance(EAST) < 0.5);
    assert!(closest > 3.0, "{closest} m from the middle of the hole");
}

#[test]
fn a_trench_cuts_the_way_and_digging_on_never_stops_it_being_followed() {
    let mut game = Game::new(60.0, &[]);
    game.field.load();
    game.settle();
    // Dug from one side of the level to the other, a bite every frame.
    for bite in -32..=32 {
        assert!(bite > 25 || game.route(WEST, EAST).is_some(), "at {bite}");
        game.field.dig(DVec3::new(0.0, 0.0, f64::from(bite)), 2.0);
        game.frame();
    }
    let done = Instant::now();
    while game.route(WEST, EAST).is_some() {
        assert!(done.elapsed() < Duration::from_secs(5), "a way through");
        game.frame();
    }
    println!(
        "cut after {:?}, the longest frame {:?}",
        done.elapsed(),
        game.longest
    );
}

#[test]
fn a_crowd_sent_to_one_place_is_on_its_way_at_once() {
    let mut game = Game::new(60.0, &[]);
    game.field.load();
    game.settle();
    // A trench with one way around it.
    for bite in -32..=20 {
        game.field.dig(DVec3::new(0.0, 0.0, f64::from(bite)), 2.0);
    }
    while game.route(WEST, EAST).is_none_or(|length| length < 58.0) {
        game.frame();
    }
    let crowd: Vec<_> = (0..400)
        .map(|i| {
            let at = WEST + DVec3::new(f64::from(i % 20), 0.0, f64::from(i / 20) - 20.0) * 0.8;
            game.object(at, NavAgentComponent::default()).1
        })
        .collect();
    for &agent in &crowd {
        agent::move_to(&mut game.world, agent, Goal::Point(EAST)).unwrap();
    }
    game.longest = Duration::ZERO;
    let mut frames = 0;
    let waiting = |game: &Game, agent: &&Entity| agent::ahead(&game.world, **agent).is_empty();
    while crowd.iter().any(|agent| waiting(&game, &agent)) {
        game.frame();
        frames += 1;
        assert!(frames < 120, "some wait");
    }
    println!(
        "400 on their way after {frames} frames, the longest {:?}",
        game.longest
    );
    for &agent in &crowd {
        assert_eq!(agent::status(&game.world, agent), Status::Moving);
        assert!(
            agent::ahead(&game.world, agent).len() > 1,
            "around the trench"
        );
    }
}
