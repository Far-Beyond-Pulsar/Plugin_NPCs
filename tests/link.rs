//! A link that is shut is waited at until it is opened.

mod game;

use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::{NavAgentComponent, NavLinkComponent};

#[test]
fn an_npc_waits_before_a_shut_link_and_crosses_when_it_opens() {
    // A wall all the way across, with a door through it.
    let mut game = Game::new(48.0, &[[-0.5, -24.0, 0.5, 24.0]]);
    game.field.load();
    let (_, link) = game.object(
        DVec3::ZERO,
        NavLinkComponent {
            from: [-1.5, 0.0, 0.0],
            to: [1.5, 0.0, 0.0],
            shut: true,
            seconds: 2.0,
            ..NavLinkComponent::default()
        },
    );
    game.settle();
    let (walker, agent) = game.object(DVec3::new(-6.0, 0.0, 0.0), NavAgentComponent::default());
    let goal = DVec3::new(6.0, 0.0, 0.0);
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
    for _ in 0..(12.0 / FRAME) as usize {
        game.frame();
    }
    assert_eq!(agent::status(&game.world, agent), Status::Moving);
    let at = game.at(walker);
    assert!(at.x < -1.0 && at.x > -2.5, "waits at {at}");

    game.world.get_mut::<NavLinkComponent>(link).unwrap().shut = false;
    for _ in 0..(12.0 / FRAME) as usize {
        game.frame();
    }
    assert_eq!(agent::status(&game.world, agent), Status::Arrived);
    assert!(game.at(walker).distance(goal) < 0.5);
}
