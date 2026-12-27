//! An NPC on a body that another plugin moves is not walked: the way is found
//! for it, and the mover says how it ends.

mod game;

use std::sync::{Arc, Mutex};

use game::{FRAME, Game};
use glam::DVec3;
use npcs_api::{Body, Mover, MoverHere, Order, Progress};
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, MoverPath, Status};
use pulsar_scenedb::{Entity, World};

/// Says what `answer` holds of every order, and keeps the last ones.
struct Fake {
    object: Entity,
    answer: Mutex<Progress>,
    orders: Mutex<Vec<Order>>,
}

impl Mover for Fake {
    fn bodies(&self, _: &World, out: &mut Vec<Body>) {
        out.push(Body {
            object: self.object,
            reach: 2.0,
        });
    }

    fn drive(&self, _: &mut World, orders: &[Order], out: &mut Vec<Progress>) {
        *self.orders.lock().unwrap() = orders.to_vec();
        let answer = self.answer.lock().unwrap().clone();
        out.extend(orders.iter().map(|_| answer.clone()));
    }
}

fn car(mover_path: MoverPath) -> (Game, Entity, Entity, Arc<Fake>) {
    let mut game = Game::new(48.0, &[]);
    game.field.load();
    game.settle();
    let (object, agent) = game.object(
        DVec3::ZERO,
        NavAgentComponent {
            mover_path,
            ..NavAgentComponent::default()
        },
    );
    let fake = Arc::new(Fake {
        object,
        answer: Mutex::new(Progress::Moving),
        orders: Mutex::default(),
    });
    let mine = game.world.spawn();
    game.world.insert(mine, MoverHere(fake.clone()));
    (game, object, agent, fake)
}

#[test]
fn the_mover_is_told_where_to_and_says_when_it_is_there() {
    for path in [MoverPath::Navmesh, MoverPath::Straight] {
        let (mut game, object, agent, fake) = car(path);
        let goal = DVec3::new(10.0, 0.0, 0.0);
        agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
        for _ in 0..(1.0 / FRAME) as usize {
            game.frame();
        }
        let orders = fake.orders.lock().unwrap().clone();
        assert_eq!(orders.len(), 1, "{path:?}");
        assert!(orders[0].next.distance(goal) < 1.0, "{orders:?}");
        assert!((orders[0].left - 10.0).abs() < 1.0, "{orders:?}");
        assert!(game.at(object).length() < 1e-6, "it was walked");
        assert_eq!(agent::status(&game.world, agent), Status::Moving);

        *fake.answer.lock().unwrap() = Progress::Arrived;
        game.frame();
        assert_eq!(agent::status(&game.world, agent), Status::Arrived);
        game.frame();
        assert!(fake.orders.lock().unwrap().is_empty());
    }
}

#[test]
fn a_stopped_one_has_no_order_and_a_failed_one_says_why() {
    let (mut game, _, agent, fake) = car(MoverPath::Straight);
    let goal = Goal::Point(DVec3::new(10.0, 0.0, 0.0));
    agent::move_to(&mut game.world, agent, goal).unwrap();
    game.frame();
    agent::stop(&mut game.world, agent);
    game.frame();
    assert!(fake.orders.lock().unwrap().is_empty());

    *fake.answer.lock().unwrap() = Progress::Failed("stuck".into());
    agent::move_to(&mut game.world, agent, goal).unwrap();
    game.frame();
    let why = Status::Failed("stuck".into());
    assert_eq!(agent::status(&game.world, agent), why);
}
