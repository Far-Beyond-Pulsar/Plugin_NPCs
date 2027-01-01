//! An NPC on a body that another plugin moves is not walked: the way is found
//! for it, and the mover says how it ends.

mod game;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

#[test]
fn one_that_flies_is_told_the_way_through_open_space() {
    // With no navmesh, and a wall 3 m high across the way.
    let mut game = Game::with_walls(&[[-1.0, -60.0, 1.0, 60.0]]);
    game.field.load();
    let start = DVec3::new(-15.0, 0.5, 0.0);
    let drone = NavAgentComponent {
        mover_path: MoverPath::Open,
        ..NavAgentComponent::default()
    };
    let (object, agent) = game.object(start, drone);
    let fake = Arc::new(Fake {
        object,
        answer: Mutex::new(Progress::Moving),
        orders: Mutex::default(),
    });
    let mine = game.world.spawn();
    game.world.insert(mine, MoverHere(fake.clone()));
    let goal = DVec3::new(15.0, 0.5, 0.0);
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
    // The space is built by jobs, which a busy machine may take long over: the
    // way leads straight on until the wall's tiles are there.
    let until = Instant::now() + Duration::from_secs(30);
    let over = |order: &Order| order.next.y > 2.9 && order.next.x < 1.5;
    let order = loop {
        game.frame();
        let order = fake.orders.lock().unwrap().first().copied();
        if let Some(order) = order.filter(over) {
            break order;
        }
        assert!(Instant::now() < until, "not told the way over: {order:?}");
    };
    assert!((30.0..32.0).contains(&order.left), "{order:?}");
    assert_eq!(game.at(object), start, "it was flown");
}
