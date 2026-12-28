//! What NPCs see and hear over ground, and what it costs for very many.

mod game;

use std::any::Any;
use std::time::{Duration, Instant};

use audio_api::{Cause, Made, Noises};
use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::attitudes;
use npcs_plugin::npcs_component::npcs_behavior::{document::ValueType, tree::Value};
use npcs_plugin::npcs_component::senses::{self, Noise};
use npcs_plugin::npcs_component::{NoticeableComponent, SensesComponent, build};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scenedb::Entity;
use pulsar_world_registry::component_id_for_class;

/// Someone of a team who senses all around.
fn person(game: &mut Game, team: &str, at: DVec3) -> Entity {
    let senses = SensesComponent {
        sight: 30.0,
        angle: 360.0,
        forgets_after: 1.0,
        ..SensesComponent::default()
    };
    person_with(game, team, at, senses)
}

fn person_with(game: &mut Game, team: &str, at: DVec3, senses: SensesComponent) -> Entity {
    let noticeable = NoticeableComponent {
        team: team.into(),
        ..NoticeableComponent::default()
    };
    let (object, _) = game.object(at, noticeable);
    let on = attachments::spawn_instance(&mut game.world, object, NewInstance::new("test"));
    game.world.insert(on.unwrap(), senses);
    object
}

fn wait(game: &mut Game, seconds: f32) {
    for _ in 0..(seconds / FRAME) as u32 {
        build::play(&mut game.world);
        senses::look(&game.world, FRAME);
        senses::notice(&mut game.world);
    }
}

fn known(game: &Game, npc: Entity, sense: &str) -> Value {
    senses::fill(&game.world, npc, sense, ValueType::Object)
}

#[test]
fn ground_hides_until_it_is_dug_away() {
    let wall = [-2.0, -10.0, -1.0, 10.0];
    let mut game = Game::new(60.0, &[wall]);
    game.field.load();
    game.settle();
    let guard = person(&mut game, "guards", DVec3::new(-8.0, 0.0, 0.0));
    let thief = person(&mut game, "thieves", DVec3::new(8.0, 0.0, 0.0));
    wait(&mut game, 0.5);
    assert_eq!(known(&game, guard, "seen"), Value::None, "behind the wall");
    let other = person(&mut game, "thieves", DVec3::new(0.0, 0.0, 16.0));
    wait(&mut game, 0.5);
    let seen = Value::Object(other.bits());
    assert_eq!(known(&game, guard, "seen"), seen, "past its end");
    assert_eq!(known(&game, thief, "seen"), Value::None);

    // Two in caves of their own, and then the ground between them goes.
    let cave = |x: f64| DVec3::new(x, -4.0, -20.0);
    for x in [8.0, 16.0] {
        game.field.dig(cave(x), 2.5);
    }
    let [one, two] = [8.0, 16.0].map(|x| cave(x) - DVec3::Y);
    let one = person(&mut game, "guards", one);
    let two = person(&mut game, "thieves", two);
    game.settle();
    wait(&mut game, 0.5);
    assert_eq!(known(&game, one, "seen"), Value::None, "ground between");
    game.field.dig(cave(12.0), 3.0);
    let dug = Instant::now();
    while known(&game, one, "seen") != Value::Object(two.bits()) {
        assert!(dug.elapsed() < Duration::from_secs(5), "it sees nobody");
        game.frame();
        senses::look(&game.world, FRAME);
        senses::notice(&mut game.world);
    }
    println!("it sees through after {:?}", dug.elapsed());
}

#[test]
fn a_wall_muffles_what_is_behind_it() {
    let wall = [-2.0, -10.0, -1.0, 10.0];
    let mut game = Game::new(60.0, &[wall]);
    game.field.load();
    game.settle();
    let npc = person(&mut game, "guards", DVec3::new(2.0, 0.0, 0.0));
    let maker = game.object(DVec3::ZERO, NoticeableComponent::default()).0;
    let mut heard = |x: f64, reach: f32| {
        // What it heard before is forgotten.
        wait(&mut game, 1.5);
        let at = DVec3::new(x, 0.0, 0.0);
        let by = Some(maker);
        senses::noise(&mut game.world, Noise { at, reach, by });
        wait(&mut game, 0.2);
        known(&game, npc, "heard") == Value::Object(maker.bits())
    };
    assert!(heard(12.0, 12.0), "in the open");
    assert!(!heard(-8.0, 12.0), "as far, behind a wall");
    assert!(heard(-3.0, 12.0), "near, behind a wall");
    assert!(heard(-8.0, 25.0), "loud, behind a wall");
    assert!(!heard(20.0, 100.0), "further than it hears");
}

#[test]
fn an_npc_hears_the_steps_of_other_teams_and_what_falls() {
    let mut game = Game::new(60.0, &[]);
    game.field.load();
    game.settle();
    let guard = person(&mut game, "guards", DVec3::ZERO);
    let team = |team: &str| NoticeableComponent {
        team: team.into(),
        visible: false,
        ..NoticeableComponent::default()
    };
    let at = DVec3::new(5.0, 0.0, 0.0);
    let thief = game.object(at, team("thieves")).0;
    let friend = game.object(at, team("guards")).0;
    let nobody = game.object(at, team("")).0;
    let vase = game.world.spawn();
    let mut heard = |by: Entity, cause: Cause| {
        // What it heard before is forgotten.
        wait(&mut game, 1.5);
        let ears = game.world.query::<&Noises>().next().unwrap().0;
        let reach = 10.0;
        let made = Made {
            at,
            reach,
            by,
            cause,
        };
        game.world.get_mut::<Noises>(ears).unwrap().make(made);
        wait(&mut game, 0.3);
        match known(&game, guard, "heard") {
            Value::Object(who) => Some(Entity::from_bits(who)),
            _ => None,
        }
    };
    assert_eq!(heard(thief, Cause::Step), Some(thief));
    assert_eq!(heard(friend, Cause::Step), None);
    assert_eq!(heard(nobody, Cause::Step), None, "a passer-by");
    // A vase that falls, and one that somebody runs into.
    assert_eq!(heard(vase, Cause::Hit(guard)), None, "its own doing");
    assert_eq!(heard(vase, Cause::Hit(friend)), None);
    assert_eq!(heard(vase, Cause::Hit(nobody)), None);
    assert_eq!(heard(vase, Cause::Hit(thief)), Some(thief));
    assert_eq!(heard(vase, Cause::Hit(vase)), Some(vase));
    // An alarm, whoever wears it.
    assert_eq!(heard(vase, Cause::Sound), Some(vase));
    assert_eq!(heard(nobody, Cause::Sound), Some(nobody));
}

#[test]
fn who_is_an_enemy_is_as_the_level_says() {
    let mut game = Game::new(60.0, &[]);
    game.field.load();
    game.settle();
    let guard = person(&mut game, "guards", DVec3::ZERO);
    let other = person(&mut game, "townsfolk", DVec3::new(5.0, 0.0, 0.0));
    wait(&mut game, 0.5);
    assert_eq!(known(&game, guard, "seen"), Value::Object(other.bits()));
    attitudes::set(&mut game.world, "townsfolk", "guards", "neutral").unwrap();
    wait(&mut game, 0.5);
    assert_eq!(known(&game, guard, "seen"), Value::None);
    attitudes::set(&mut game.world, "guards", "townsfolk", "hostile").unwrap();
    wait(&mut game, 0.5);
    assert_eq!(known(&game, guard, "seen"), Value::Object(other.bits()));
    assert!(attitudes::set(&mut game.world, "guards", "townsfolk", "cross").is_err());
}

#[test]
fn what_happens_between_a_look_and_noticing_it_is_kept() {
    let mut game = Game::new(60.0, &[]);
    let guard = person(&mut game, "guards", DVec3::ZERO);
    let thief = person(&mut game, "thieves", DVec3::new(0.0, 0.0, -5.0));
    let behind = person(&mut game, "thieves", DVec3::new(0.0, 0.0, 40.0));
    let on = |class: &str| {
        let its = attachments::instances(&game.world, guard);
        let id = component_id_for_class(class).unwrap();
        let one = its
            .into_iter()
            .find(|&one| game.world.has_component(one, id));
        (one.unwrap(), id)
    };
    let (noticeable, senses) = (on("NoticeableComponent"), on("SensesComponent"));
    let mut then = |(on, class), method: &str, by: Option<Entity>| {
        // Whatever frame it looks in, this comes in between.
        for _ in 0..30 {
            senses::look(&game.world, FRAME);
            let args = by.map(|by| Box::new(by) as Box<dyn Any>);
            let mut args: Vec<_> = args.into_iter().collect();
            game.world
                .call_component_method(on, class, method, &mut args)
                .unwrap();
            senses::notice(&mut game.world);
        }
        ["attacker", "seen"].map(|sense| known(&game, guard, sense))
    };
    let hurt = then(noticeable, "report_damage", Some(behind));
    let [by, seen] = [behind, thief].map(|who| Value::Object(who.bits()));
    assert_eq!(hurt, [by, seen], "it is hurt, and sees on");
    assert_eq!(then(senses, "forget", None), [Value::None, Value::None]);
}

#[test]
fn everyone_in_a_mob_is_seen() {
    let mut game = Game::new(60.0, &[]);
    let guard = person(&mut game, "guards", DVec3::ZERO);
    let mob: Vec<Entity> = (0..24)
        .map(|n| {
            let at = DVec3::new(f64::from(n % 6), 0.0, 5.0 + f64::from(n / 6));
            person(&mut game, "thieves", at)
        })
        .collect();
    wait(&mut game, 0.9);
    // The nearest of those left, until none is.
    let mut left = mob;
    while let Value::Object(nearest) = known(&game, guard, "seen") {
        let before = left.len();
        left.retain(|who| who.bits() != nearest);
        assert_eq!(left.len(), before - 1);
        game.world.despawn(Entity::from_bits(nearest));
    }
    assert!(left.is_empty(), "{} not seen", left.len());
}

/// `cargo test --release -p npcs_plugin --test senses -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn ten_thousand() {
    let walls: Vec<[f64; 4]> = (0..400)
        .map(|n| {
            [
                f64::from(n % 20) * 16.0 - 156.0,
                f64::from(n / 20) * 16.0 - 156.0,
            ]
        })
        .map(|[x, z]| [x, z, x + 1.0, z + 8.0])
        .collect();
    let mut game = Game::new(320.0, &walls);
    game.field.load();
    game.settle();
    let mut state = 7u64;
    let mut any = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as f64 / f64::from(1u32 << 31)
    };
    for n in 0..10_000 {
        let at = DVec3::new(any() * 300.0 - 150.0, 0.0, any() * 300.0 - 150.0);
        person_with(
            &mut game,
            ["red", "blue"][n % 2],
            at,
            SensesComponent::default(),
        );
    }
    let mut took: Vec<Duration> = (0..240)
        .map(|_| {
            let started = Instant::now();
            senses::look(&game.world, FRAME);
            senses::notice(&mut game.world);
            started.elapsed()
        })
        .skip(60)
        .collect();
    took.sort();
    println!("a frame: median {:?}, most {:?}", took[90], took[179]);
}
