//! An agent that is set to goes back to where it stood when it was pushed off.

mod game;

use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Status};
use pulsar_scene_model::{Transform, TransformValue};
use pulsar_scenedb::Entity;

/// Put `object` at `to`, as whoever pushes it does, and walk on for a while:
/// where it is then.
fn pushed(game: &mut Game, object: Entity, to: DVec3) -> DVec3 {
    let place = TransformValue {
        position: to.to_array(),
        ..TransformValue::default()
    };
    game.world.insert(object, Transform::new(place));
    for _ in 0..(5.0 / FRAME) as usize {
        game.frame();
    }
    game.at(object)
}

fn guard(returns_to_place: bool) -> (Game, Entity, Entity) {
    let mut game = Game::new(48.0, &[]);
    game.field.load();
    game.settle();
    let (object, agent) = game.object(
        DVec3::ZERO,
        NavAgentComponent {
            returns_to_place,
            ..NavAgentComponent::default()
        },
    );
    // It has a place before it was ever sent anywhere.
    if returns_to_place {
        for _ in 0..10 {
            game.frame();
        }
    }
    (game, object, agent)
}

#[test]
fn a_guard_that_is_pushed_off_its_post_walks_back() {
    let (mut game, object, agent) = guard(true);
    let end = pushed(&mut game, object, DVec3::new(2.0, 0.0, 0.0));
    assert!(end.length() < 0.5, "stayed at {end}");
    assert_eq!(agent::status(&game.world, agent), Status::Idle);
}

#[test]
fn one_that_is_not_set_to_stays_where_it_was_pushed() {
    let (mut game, object, _) = guard(false);
    let away = DVec3::new(2.0, 0.0, 0.0);
    let end = pushed(&mut game, object, away);
    assert!(end.distance(away) < 0.1, "went to {end}");
}

#[test]
fn one_put_far_off_takes_that_for_its_place() {
    let (mut game, object, _) = guard(true);
    let away = DVec3::new(12.0, 0.0, 0.0);
    let end = pushed(&mut game, object, away);
    assert!(end.distance(away) < 0.1, "went to {end}");
}
