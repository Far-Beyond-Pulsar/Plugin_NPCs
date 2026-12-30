//! How an agent gets going and stops, and what it tells its animation of it.

mod game;

use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use pulsar_scene_model::motion::Course;

#[test]
fn a_runner_speeds_up_says_its_way_around_the_corner_and_brakes() {
    // A wall from the south to z = 4.
    let mut game = Game::new(48.0, &[[-0.5, -24.0, 0.5, 4.0]]);
    game.field.load();
    game.settle();
    let (runner, agent) = game.object(
        DVec3::new(-6.0, 0.0, 0.0),
        NavAgentComponent {
            running: true,
            ..NavAgentComponent::default()
        },
    );
    game.world.insert(runner, Course::default());
    let goal = DVec3::new(6.0, 0.0, 0.0);
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();

    let most = 20.0 * f64::from(FRAME);
    let (mut before, mut speed) = (game.at(runner), 0.0);
    let (mut top, mut told) = (0.0f64, 0);
    for _ in 0..(10.0 / FRAME) as usize {
        agent::drive(&mut game.world, FRAME);
        let at = game.at(runner);
        let now = at.distance(before) / f64::from(FRAME);
        assert!(now - speed < most * 1.1, "from {speed} to {now} m/s");
        (before, speed, top) = (at, now, top.max(now));
        let course = game.world.get::<Course>(runner).unwrap().clone();
        game.world.get_mut::<Course>(runner).unwrap().heard();
        if course.is_said() {
            told += 1;
            // Around the wall's end, then where it was sent.
            assert_eq!((course.speed, course.acceleration), (4.5, 20.0));
            assert!(course.way.last().unwrap().distance(goal) < 0.1);
            assert!(at.x > 0.0 || course.way.iter().any(|to| to.z > 4.0));
        } else {
            assert_ne!(agent::status(&game.world, agent), Status::Moving);
        }
    }
    assert_eq!(agent::status(&game.world, agent), Status::Arrived);
    assert!(told > 60 && top > 4.4, "told {told} times, {top} m/s");
    let end = game.at(runner);
    assert!(end.distance(goal) < 0.5 && speed == 0.0, "{end}");
}

#[test]
fn who_follows_an_object_that_goes_away_says_so() {
    let mut game = Game::new(48.0, &[]);
    game.field.load();
    game.settle();
    // One is on its way when what it follows goes, the other has no way yet.
    for seconds in [1.0, 0.0] {
        let (walker, agent) =
            game.object(DVec3::new(-6.0, 0.0, 0.0), NavAgentComponent::default());
        let (target, _) = game.object(DVec3::new(6.0, 0.0, 0.0), Course::default());
        agent::move_to(&mut game.world, agent, Goal::Object(target)).unwrap();
        for _ in 0..(seconds / FRAME) as usize {
            agent::drive(&mut game.world, FRAME);
        }
        let from = game.at(walker);
        assert_eq!(from.x > -5.5, seconds > 0.0, "{from}");
        game.world.despawn(target);
        for _ in 0..(8.0 / FRAME) as usize {
            agent::drive(&mut game.world, FRAME);
        }
        let status = agent::status(&game.world, agent);
        assert_eq!(status, Status::Failed("what it follows is gone".into()));
        let went = game.at(walker).distance(from);
        assert!(went < 1.0, "it stops: {went} m");
        game.world.despawn(walker);
    }
}
