//! Spots that only so many use at once.

mod game;

use game::Game;
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::activity::{ActivitySpotComponent, leave, take};
use pulsar_scenedb::Entity;

fn spot(game: &mut Game, kind: &str, holds: u32, x: f64) -> Entity {
    let spot = ActivitySpotComponent {
        kind: kind.into(),
        holds,
    };
    game.object(DVec3::new(x, 0.0, 0.0), spot).0
}

#[test]
fn the_nearest_free_spot_of_its_kind_is_taken() {
    let mut game = Game::new(60.0, &[]);
    let near = spot(&mut game, "bench", 1, 2.0);
    let far = spot(&mut game, "bench", 1, 8.0);
    spot(&mut game, "post", 1, 1.0);
    let [one, two, three] =
        [0; 3].map(|_| game.object(DVec3::ZERO, NavAgentComponent::default()).0);
    assert_eq!(take(&mut game.world, one, "bench", 20.0), Ok(near));
    assert_eq!(take(&mut game.world, two, "Bench", 20.0), Ok(far));
    assert!(take(&mut game.world, three, "bench", 20.0).is_err());
    leave(&mut game.world, one);
    assert_eq!(take(&mut game.world, three, "bench", 20.0), Ok(near));
    assert!(take(&mut game.world, one, "bench", 1.0).is_err(), "too far");
}
