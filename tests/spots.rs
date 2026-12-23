//! The places NPCs choose to go to.

mod game;

use std::time::Instant;

use game::Game;
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::Goal;
use npcs_plugin::npcs_component::navigation;
use npcs_plugin::npcs_component::spots::{Want, find};
use pulsar_scenedb::Entity;

/// Fields with a wall to hide behind, and one place walled in all around.
fn game() -> Game {
    let walls = [
        [4.0, -3.0, 5.0, 3.0],
        [-20.0, -20.0, -14.0, -19.0],
        [-20.0, -15.0, -14.0, -14.0],
        [-20.0, -20.0, -19.0, -14.0],
        [-15.0, -20.0, -14.0, -14.0],
    ];
    let mut game = Game::new(60.0, &walls);
    game.field.load();
    game.settle();
    game
}

fn spots(game: &Game, npc: Entity, range: f64, want: Want) -> Vec<Result<DVec3, String>> {
    let (agent, mut seed) = (NavAgentComponent::default(), 3);
    let here = game.at(npc);
    (0..50)
        .map(|_| find(&game.world, npc, &agent, here, range, want, &mut seed))
        .collect()
}

#[test]
fn it_goes_where_it_was_asked_to() {
    let mut game = game();
    let npc = game.object(DVec3::ZERO, NavAgentComponent::default()).0;
    let enemy = DVec3::new(-10.0, 0.0, 0.0);
    let hidden = |at: &DVec3, from: DVec3| {
        let up = DVec3::Y * 1.6;
        let navigation = navigation::of(&game.world).unwrap();
        let navigation = navigation.read();
        navigation.screens().unwrap().hides(from + up, *at + up)
    };

    for spot in spots(&game, npc, 10.0, Want::Any) {
        let spot = spot.unwrap();
        assert!(spot.length() <= 11.0 && spot.length() > 1.0, "{spot}");
        assert!(game.route(DVec3::ZERO, spot).is_some(), "{spot}");
    }
    let mut far = Vec::new();
    for spot in spots(&game, npc, 12.0, Want::Hidden(Goal::Point(enemy))) {
        let spot = spot.unwrap();
        assert!(hidden(&spot, enemy), "{spot} is in the open");
        far.push(spot.length());
    }
    far.sort_by(f64::total_cmp);
    assert!(far[25] < 8.0, "it runs past the wall: {far:?}");
    for spot in spots(&game, npc, 12.0, Want::Away(Goal::Point(enemy))) {
        let spot = spot.unwrap();
        assert!(spot.distance(enemy) > 18.0, "{spot} is not far");
    }
    let behind = DVec3::new(10.0, 0.0, 0.0);
    assert!(hidden(&DVec3::ZERO, behind));
    for spot in spots(&game, npc, 12.0, Want::View(Goal::Point(behind))) {
        assert!(!hidden(&spot.unwrap(), behind));
    }
}

#[test]
fn it_says_when_there_is_no_such_place() {
    let mut game = game();
    let inside = DVec3::new(-17.0, 0.0, -17.0);
    let npc = game.object(inside, NavAgentComponent::default()).0;
    // Nothing beyond the walls is chosen: there is no way out.
    for spot in spots(&game, npc, 12.0, Want::Any) {
        let away = spot.map_or(0.0, |spot| spot.distance(inside));
        assert!(away < 4.0, "through the wall, {away} m");
    }
    let above = Want::Hidden(Goal::Point(inside));
    assert!(spots(&game, npc, 12.0, above).iter().all(Result::is_err));
}

/// `cargo test --release -p npcs_plugin --test spots -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn a_thousand() {
    let mut game = game();
    let npc = game.object(DVec3::ZERO, NavAgentComponent::default()).0;
    let enemy = Goal::Point(DVec3::new(-10.0, 0.0, 0.0));
    let wants = [
        Want::Any,
        Want::Hidden(enemy),
        Want::Away(enemy),
        Want::View(enemy),
    ];
    for want in wants {
        let started = Instant::now();
        (0..20).for_each(|_| drop(spots(&game, npc, 20.0, want)));
        println!("{want:?}: {:?} each", started.elapsed() / 1000);
    }
}
