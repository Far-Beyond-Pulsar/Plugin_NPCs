//! NPCs in the game of someone who joined a server.

mod game;

use game::Game;
use glam::DVec3;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::{NavAgentComponent, NpcGroupComponent, group, navigation};
use pulsar_class::replication::mirror_server;
use pulsar_scene_model::{Name, SceneWorldExt, SpawnObject};
use pulsar_world_registry::attach_value;

/// The server says where they are and how many. Nothing else may move them, and
/// a player's machine does not pay for a navmesh.
#[test]
fn a_client_neither_moves_nor_makes_npcs() {
    let run = |is_client: bool| {
        let mut game = Game::new(32.0, &[]);
        game.field.load();
        if is_client {
            mirror_server(&mut game.world, 1);
            (0..30).for_each(|_| game.frame());
        } else {
            game.settle();
        }
        let (npc, agent) = game.object(DVec3::ZERO, NavAgentComponent::default());
        agent::move_to(&mut game.world, agent, Goal::Point(DVec3::X * 5.0)).unwrap();
        let one = SpawnObject::new("One of many").with_id("one");
        let one = game.world.spawn_object(one).unwrap();
        attach_value(&mut game.world, one, NpcGroupComponent::default()).unwrap();
        for _ in 0..60 {
            group::gather(&mut game.world);
            game.frame();
        }
        let named = game.world.query::<&Name>().count();
        let has_ground = navigation::of(&game.world).is_some();
        (
            game.at(npc).x,
            named,
            has_ground,
            agent::status(&game.world, agent),
        )
    };
    let (x, objects, has_ground, status) = run(false);
    assert!(x > 0.5 && has_ground, "it walks where the game decides");
    assert_eq!((objects, status), (3 + 9, Status::Moving));
    let (x, objects, has_ground, _) = run(true);
    assert_eq!((x, objects, has_ground), (0.0, 3, false));
}
