//! The `nearest` sense, and what it costs for a thousand.

mod game;

use std::time::{Duration, Instant};

use game::Game;
use glam::DVec3;
use npcs_plugin::npcs_component::npcs_behavior::tree::Near;
use npcs_plugin::npcs_component::senses::nearest::{EVERY, Index, Seeker};
use npcs_plugin::npcs_component::{NavAgentComponent, PatrolRouteComponent, navigation};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::{Name, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};

/// Any component does; this one has nothing to set up.
const WANTED: &str = "PatrolRouteComponent";

fn near(within: f64) -> Near {
    Near {
        class: WANTED.into(),
        within,
    }
}

fn object(world: &mut World, at: DVec3) -> Entity {
    let object = world.spawn();
    world.insert(object, Name("Object".into()));
    let place = TransformValue {
        position: at.to_array(),
        ..TransformValue::default()
    };
    world.insert(object, Transform::new(place));
    object
}

/// An object with the component that is looked for: both.
fn thing(world: &mut World, at: DVec3) -> (Entity, Entity) {
    let object = object(world, at);
    let instance = attachments::spawn_instance(world, object, NewInstance::new(WANTED));
    let instance = instance.unwrap();
    world.insert(instance, PatrolRouteComponent::default());
    (object, instance)
}

/// What the NPC at `npc` finds at `clock`, keeping `had`.
fn find(
    game: &Game,
    index: &mut Index,
    npc: Entity,
    had: Option<Entity>,
    clock: f64,
) -> Option<Entity> {
    index.refresh(&game.world, WANTED, clock);
    let navigation = navigation::of(&game.world);
    let navigation = navigation.as_ref().map(|navigation| navigation.read());
    let seeker = Seeker::new(&game.world, navigation.as_deref(), npc).unwrap();
    index
        .find(&seeker, &near(30.0), had)
        .map(|(object, _)| object)
}

#[test]
fn the_nearest_it_can_walk_to_is_found() {
    // One place walled in all around.
    let walls = [
        [-20.0, -20.0, -14.0, -19.0],
        [-20.0, -15.0, -14.0, -14.0],
        [-20.0, -20.0, -19.0, -14.0],
        [-15.0, -20.0, -14.0, -14.0],
    ];
    let mut game = Game::new(60.0, &walls);
    game.field.load();
    game.settle();
    let npc = game
        .object(DVec3::new(-10.0, 0.0, -10.0), NavAgentComponent::default())
        .0;
    let mut index = Index::default();
    assert_eq!(find(&game, &mut index, npc, None, 0.0), None, "nothing yet");

    let walled_in = thing(&mut game.world, DVec3::new(-17.0, 0.0, -17.0)).0;
    let (far, far_instance) = thing(&mut game.world, DVec3::new(8.0, 0.0, -10.0));
    let (close, close_instance) = thing(&mut game.world, DVec3::new(-2.0, 0.0, -10.0));
    thing(&mut game.world, DVec3::new(29.0, 0.0, 29.0));
    let mut clock = EVERY;
    let mut find = |game: &Game, index: &mut Index, had| {
        clock += EVERY;
        find(game, index, npc, had, clock)
    };
    assert_eq!(
        find(&game, &mut index, None),
        Some(close),
        "not {walled_in:?}"
    );

    // One it has is kept unless another is clearly nearer.
    let (nearer, nearer_instance) = thing(&mut game.world, DVec3::new(-3.0, 0.0, -10.0));
    assert_eq!(find(&game, &mut index, None), Some(nearer));
    assert_eq!(find(&game, &mut index, Some(close)), Some(close));
    assert_eq!(find(&game, &mut index, Some(far)), Some(nearer));

    for instance in [close_instance, nearer_instance] {
        game.world.despawn(instance);
    }
    assert_eq!(
        find(&game, &mut index, Some(close)),
        Some(far),
        "they are gone"
    );
    game.world.despawn(far_instance);
    assert_eq!(
        find(&game, &mut index, Some(far)),
        None,
        "nothing to walk to"
    );
}

/// `cargo test --release -p npcs_plugin --test nearest -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn a_thousand() {
    let walls: Vec<[f64; 4]> = (0..100)
        .map(|n| {
            [
                f64::from(n % 10) * 16.0 - 76.0,
                f64::from(n / 10) * 16.0 - 76.0,
            ]
        })
        .map(|[x, z]| [x, z, x + 1.0, z + 8.0])
        .collect();
    let mut game = Game::new(160.0, &walls);
    game.field.load();
    game.settle();
    let mut state = 7u64;
    let mut any = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    };
    let mut at = move || DVec3::new(any() * 150.0 - 75.0, 0.0, any() * 150.0 - 75.0);
    for _ in 0..500 {
        thing(&mut game.world, at());
    }
    let npcs: Vec<Entity> = (0..1000)
        .map(|_| game.object(at(), NavAgentComponent::default()).0)
        .collect();
    let mut index = Index::default();
    let navigation = navigation::of(&game.world).unwrap();
    let navigation = navigation.read();
    let (mut bringing, mut finding, mut found) = (Vec::new(), Vec::new(), 0);
    for round in 0..40 {
        let started = Instant::now();
        index.refresh(&game.world, WANTED, f64::from(round) * EVERY);
        bringing.push(started.elapsed());
        let started = Instant::now();
        for &npc in &npcs {
            let seeker = Seeker::new(&game.world, Some(&navigation), npc).unwrap();
            found += usize::from(index.find(&seeker, &near(30.0), None).is_some());
        }
        finding.push(started.elapsed());
    }
    let middle = |mut all: Vec<Duration>| {
        all.sort();
        (all[all.len() / 2], all[all.len() - 1])
    };
    println!(
        "1000 NPCs among 500 things, {} of them found one each round\n\
         bringing the things up to date: median and most {:?}\n\
         all 1000 finding theirs, on one core: median and most {:?}",
        found / 40,
        middle(bringing),
        middle(finding),
    );
}
