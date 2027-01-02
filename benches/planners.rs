//! A thousand NPCs that plan, against *Time for NPCs*. A measurement:
//!
//! ```text
//! cargo bench -p npcs_plugin --bench planners
//! ```

#[path = "../tests/game/mod.rs"]
mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use game::{FRAME, Game, NoScripts};
use glam::DVec3;
use npcs_plugin::npcs_component::controller::{self, AiControllerComponent, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use npcs_plugin::npcs_component::{
    ActivitySpotComponent, NavAgentComponent, NoticeableComponent, SensesComponent, agent, build,
    watch,
};
use pulsar_scene_model::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;

const NPCS: usize = 1000;
const SECOND: usize = 60;

fn object(world: &mut World, id: &str, at: DVec3) -> Entity {
    let spawn = SpawnObject::new(id).with_id(id);
    let object = world.spawn_object(spawn).unwrap();
    let place = TransformValue {
        position: at.to_array(),
        ..Default::default()
    };
    world.insert(object, Transform::new(place));
    object
}

/// Median, 99th of a hundred and most, in milliseconds.
fn spread(mut all: Vec<Duration>) -> String {
    all.sort();
    let ms = |at: usize| all[at].as_secs_f64() * 1000.0;
    format!(
        "median {:.2} ms, p99 {:.2} ms, most {:.2} ms",
        ms(all.len() / 2),
        ms(all.len() * 99 / 100),
        ms(all.len() - 1)
    )
}

fn a_thousand_that_plan() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/armed_guard");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(&project);

    let mut game = Game::new(160.0, &[]);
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
    let world = &mut game.world;
    for n in 0..200 {
        let weapon = object(world, &format!("weapon{n}"), at());
        attach_value(world, weapon, ActivitySpotComponent::default()).unwrap();
    }
    for n in 0..100 {
        let intruder = object(world, &format!("intruder{n}"), at());
        let noticeable = NoticeableComponent {
            team: "Intruders".into(),
            ..NoticeableComponent::default()
        };
        attach_value(world, intruder, noticeable).unwrap();
    }
    let minds: Vec<Entity> = (0..NPCS)
        .map(|n| {
            let npc = object(world, &format!("npc{n}"), at());
            attach_value(world, npc, NavAgentComponent::default()).unwrap();
            let senses = SensesComponent {
                angle: 360.0,
                ..SensesComponent::default()
            };
            attach_value(world, npc, senses).unwrap();
            let noticeable = NoticeableComponent {
                team: "NPCs".into(),
                ..NoticeableComponent::default()
            };
            attach_value(world, npc, noticeable).unwrap();
            let controller = AiControllerComponent {
                behavior_asset: "plugins/NPCs/behaviors/ArmedGuard.behavior".into(),
                ..AiControllerComponent::default()
            };
            attach_value(world, npc, controller).unwrap()
        })
        .collect();

    // One frame: what walking takes, and what deciding with its senses does.
    let frame = |game: &mut Game| {
        let started = Instant::now();
        build::play(&mut game.world);
        agent::drive(&mut game.world, FRAME);
        let walking = started.elapsed();
        let started = Instant::now();
        controller::look(&game.world, FRAME);
        controller::think(&mut game.world, &mut NoScripts, FRAME);
        let thinking = started.elapsed();
        let whole = walking + thinking;
        std::thread::sleep(Duration::from_secs_f32(FRAME).saturating_sub(whole));
        (walking, thinking)
    };
    let begun = |game: &Game| {
        let brains = game.world.query::<&Brain>();
        brains.filter(|(_, brain)| brain.runner.is_some()).count()
    };
    let planning = |game: &Game| {
        let brains = game.world.query::<&Brain>();
        brains
            .filter(|(_, brain)| !brain.plans().is_empty())
            .count()
    };

    let until = Instant::now() + Duration::from_secs(60);
    while begun(&game) < NPCS {
        assert!(Instant::now() < until, "only {} began", begun(&game));
        frame(&mut game);
    }
    for _ in 0..3 * SECOND {
        frame(&mut game);
    }

    // Ten seconds as they are, then ten in which every NPC is given a weapon
    // or robbed of it once a second, so that each plans again.
    for (title, robbed) in [("left to it", false), ("each robbed once a second", true)] {
        let (mut walking, mut thinking, mut whole) = (Vec::new(), Vec::new(), Vec::new());
        let mut with_a_plan = 0;
        for n in 0..10 * SECOND {
            if robbed {
                for (k, &mind) in minds.iter().enumerate().skip(n % SECOND).step_by(SECOND) {
                    let has = Value::YesNo((n / SECOND + k) % 2 == 0);
                    controller::remember(&mut game.world, mind, "Armed".into(), has).unwrap();
                }
            }
            let (walk, think) = frame(&mut game);
            walking.push(walk);
            thinking.push(think);
            whole.push(walk + think);
            if n % SECOND == 0 {
                with_a_plan += planning(&game);
            }
        }
        let told = watch::look(&mut game.world, "npc0").unwrap_or_default();
        println!(
            "{NPCS} NPCs, {title}: {} with a plan on average\n\
             \x20 navmesh and walking: {}\n\
             \x20 senses and deciding: {}\n\
             \x20 all of them: {}",
            with_a_plan / 10,
            spread(walking),
            spread(thinking),
            spread(whole),
        );
        for line in &told.costs {
            println!("  {line}");
        }
    }
    println!(
        "*Time for NPCs* is 8 ms a frame by default: walking 4 ms, looking 1.5 ms, \
         deciding 1.5 ms. NPCs that find no time in a frame wait, as the lines above say."
    );
}

fn main() {
    // `cargo bench` passes `--bench`; `cargo test --all-targets` runs this too, without it.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    a_thousand_that_plan();
}
