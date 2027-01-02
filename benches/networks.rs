//! Two thousand guards who all hear of one intruder in the same frame, with a
//! Task Network and with a tree that does the same, once all in the same state
//! and once each in another. A measurement:
//!
//! ```text
//! cargo bench -p npcs_plugin --bench networks
//! ```
//!
//! `NETWORKS_NPCS` (default 2000) and `NETWORKS_SECONDS` measured after the
//! alarm (default 10). With `NETWORKS_BUSY` set the thread works through the
//! rest of each frame, as the rest of a game does, and does not sleep.

#[path = "../tests/game/mod.rs"]
mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;
use game::{Game, NoScripts};
use glam::DVec3;
use npcs_plugin::npcs_component::controller::{self, AiControllerComponent, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use npcs_plugin::npcs_component::{
    NavAgentComponent, PatrolRouteComponent, agent, build, route::RoutePoint,
};
use pulsar_scene_model::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;
use serde_json::{Value as Json, json};

/// A game at 30 frames a second.
const STEP: f32 = 1.0 / 30.0;
const SECOND: usize = 30;
/// Metres a side.
const SIDE: f64 = 240.0;
const NETWORK: &str = "Network.behavior";
const TREE: &str = "Tree.behavior";

/// The example's guard, told of the intruder and the weapon instead of seeing
/// them, so that all are told in one frame.
fn network(example: &Json) -> Json {
    let mut file = example.clone();
    for value in file["memory"].as_array_mut().unwrap() {
        let value = value.as_object_mut().unwrap();
        value.remove("filled_by");
        value.insert("from_outside".into(), true.into());
    }
    file.as_object_mut().unwrap().remove("cases");
    file
}

/// The same steps in a tree: each way with all it needs written out, but for
/// the locked door, which a tree finds when it is there.
fn tree(example: &Json) -> Json {
    let mut file = network(example);
    let all = file["nodes"].clone();
    let when = |value: &str, is: &str, than: Json| {
        let mut one = json!({ "value": value, "is": is, "on_change": "both" });
        if !than.is_null() {
            one["than"] = than;
        }
        one
    };
    let told = || when("target", "set", Json::Null);
    let armed = |yes: bool| when("armed", "equal", yes.into());
    let ways = [
        (
            "shoot",
            vec![told(), armed(true), when("ammo", "more", 0.into())],
            vec!["to_target", "warn", "fire"],
        ),
        (
            "fetch",
            vec![told(), armed(false), when("ammo", "more", 0.into())],
            vec!["to_weapon", "pick_up"],
        ),
        (
            "raise_alarm",
            vec![told(), when("raised", "equal", false.into())],
            vec!["to_alarm", "pull_alarm"],
        ),
        ("hold", vec![told()], vec!["take_cover", "rest_in_cover"]),
        ("patrol", vec![], vec!["follow_route", "rest"]),
    ];
    let mut nodes = json!({ "top": { "kind": "selector",
        "children": ways.iter().map(|way| way.0).collect::<Vec<_>>() } });
    for (id, conditions, steps) in ways {
        nodes[id] = json!({ "kind": "sequence", "name": all[id]["name"],
            "conditions": conditions, "children": steps });
        for step in steps {
            let (like, to) = match step {
                "to_weapon" => ("to_thing", Some("weapon")),
                "to_alarm" => ("to_thing", Some("alarm")),
                "rest_in_cover" => ("rest", None),
                step => (step, None),
            };
            let mut card = json!({ "kind": all[like]["kind"], "name": all[like]["name"],
                "settings": all[like]["settings"] });
            if let Some(to) = to {
                card["settings"]["to"] = json!({ "memory": to });
            }
            nodes[step] = card;
        }
    }
    file["root"] = "top".into();
    file["nodes"] = nodes;
    file
}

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

struct Crowd {
    game: Game,
    minds: Vec<Entity>,
    /// Work through the rest of each frame, as the rest of a game does. A
    /// processor that sleeps there wakes up slow.
    busy: bool,
}

/// What a frame took: finding ways and walking, and deciding.
#[derive(Clone, Copy, Default)]
struct Took {
    walking: Duration,
    deciding: Duration,
}

impl Crowd {
    fn begin(file: &str, count: usize) -> Self {
        let mut game = Game::new(SIDE as f32 + 10.0, &[]);
        game.field.load();
        game.settle();
        let mut state = 7u64;
        let mut any = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as f64 / f64::from(1u32 << 31) - 0.5
        };
        let world = &mut game.world;
        let minds = (0..count)
            .map(|n| {
                let at = DVec3::new(any() * SIDE, 0.0, any() * SIDE);
                let npc = object(world, &format!("npc{n}"), at);
                let point = |z| RoutePoint {
                    position: [0.0, 0.0, z],
                    wait: 1.0,
                };
                let route = PatrolRouteComponent {
                    points: vec![point(-4.0), point(4.0)],
                    ..PatrolRouteComponent::default()
                };
                attach_value(world, npc, route).unwrap();
                attach_value(world, npc, NavAgentComponent::default()).unwrap();
                let controller = AiControllerComponent {
                    behavior_asset: file.into(),
                    ..AiControllerComponent::default()
                };
                attach_value(world, npc, controller).unwrap()
            })
            .collect();
        let mut crowd = Self {
            game,
            minds,
            busy: std::env::var_os("NETWORKS_BUSY").is_some(),
        };
        let until = Instant::now() + Duration::from_secs(60);
        while !crowd.all(|brain| brain.runner.is_some()) {
            assert!(Instant::now() < until, "not all began");
            crowd.frame();
        }
        crowd
    }

    fn all(&self, holds: impl Fn(&Brain) -> bool) -> bool {
        let brains = self.minds.iter();
        let mut brains = brains.map(|&mind| self.game.world.get::<Brain>(mind));
        brains.all(|brain| brain.is_some_and(&holds))
    }

    fn frame(&mut self) -> Took {
        let world = &mut self.game.world;
        let started = Instant::now();
        build::play(world);
        agent::drive(world, STEP);
        let walking = started.elapsed();
        let started = Instant::now();
        controller::look(world, STEP);
        controller::think(world, &mut NoScripts, STEP);
        let deciding = started.elapsed();
        let left = Duration::from_secs_f32(STEP).saturating_sub(walking + deciding);
        if self.busy {
            let until = Instant::now() + left;
            while Instant::now() < until {
                std::hint::spin_loop();
            }
        } else {
            std::thread::sleep(left);
        }
        Took { walking, deciding }
    }

    fn tell(&mut self, n: usize, name: &str, value: Value) {
        let world = &mut self.game.world;
        controller::remember(world, self.minds[n], name.into(), value).unwrap();
    }
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// Median, 99th of a hundred and most, in milliseconds.
fn spread(mut all: Vec<Duration>) -> String {
    all.sort();
    let at = |n: usize| ms(all[n]);
    let last = all.len() - 1;
    format!(
        "median {:5.2}, p99 {:5.2}, most {:5.2} ms",
        at(all.len() / 2),
        at(last * 99 / 100),
        at(last)
    )
}

fn number(name: &str, default: usize) -> usize {
    let set = std::env::var(name).ok();
    set.map_or(default, |it| it.parse().expect("a number"))
}

/// Tell all of `count` guards that run `file` of the intruder in one frame, and
/// print what the frames after it take.
fn alarm(file: &str, count: usize, seconds: usize, alike: bool) {
    let mut crowd = Crowd::begin(file, count);
    let world = &mut crowd.game.world;
    let mut place =
        |id: &str, x: f64, z: f64| Value::Object(object(world, id, DVec3::new(x, 0.0, z)).bits());
    let intruder = place("intruder", 0.0, 0.0);
    let things = [
        ("Weapon", place("weapon", -60.0, 0.0)),
        ("Armoury Door", place("armoury_door", -50.0, 0.0)),
        ("Hall Door", place("hall_door", 0.0, 50.0)),
        ("Alarm", place("alarm", 0.0, 60.0)),
    ];
    for n in 0..count {
        for (name, thing) in &things {
            crowd.tell(n, name, thing.clone());
        }
        if !alike {
            // The shots alone make each state another.
            crowd.tell(n, "Ammo", Value::Integer(n as i64));
            crowd.tell(n, "Magazines", Value::Integer(n as i64 % 3));
            crowd.tell(n, "Armed", Value::YesNo(n % 2 == 0));
            crowd.tell(n, "Armoury Open", Value::YesNo(n % 4 < 2));
            crowd.tell(n, "Has Key", Value::YesNo(n % 3 == 0));
        }
    }
    let before: Vec<Took> = (0..5 * SECOND).map(|_| crowd.frame()).collect();

    for n in 0..count {
        crowd.tell(n, "Target", intruder.clone());
    }
    // Whether it left its patrol, by what it does and what it plans.
    let left = |brain: &Brain| {
        let patrols = |text: &str| text.contains("Follow the route") || text.contains("Patrol");
        !patrols(&brain.branch()) && !brain.plans().iter().any(|plan| patrols(plan))
    };
    let mut frames = Vec::new();
    let mut all_left = None;
    for n in 0..seconds * SECOND {
        frames.push(crowd.frame());
        if all_left.is_none() && crowd.all(left) {
            all_left = Some(n + 1);
        }
    }
    let all_left = all_left.map_or_else(
        || "NOT ALL by the end".into(),
        |n| {
            let seconds = n as f32 * STEP;
            format!("all after {n} frames, {seconds:.2} s of the game")
        },
    );
    println!(
        "{file}, {}",
        if alike {
            "all alike"
        } else {
            "each in another state"
        }
    );
    println!("  left the patrol: {all_left}");
    let first = &frames[..SECOND.min(frames.len())];
    for (title, frames) in [
        ("patrolling", &before[..]),
        ("the second after the alarm", first),
        ("all measured after it", &frames[..]),
    ] {
        let of = |part: fn(&Took) -> Duration| spread(frames.iter().map(part).collect());
        println!("  {title}:");
        println!("    deciding {}", of(|it| it.deciding));
        println!("    walking  {}", of(|it| it.walking));
        println!("    both     {}", of(|it| it.walking + it.deciding));
    }
}

fn two_thousand_hear_one_alarm() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/locked_armoury/behaviors/Guard.behavior");
    let example: Json =
        serde_json::from_str(&virtual_fs::read_to_string(&example).unwrap()).unwrap();
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join("networks");
    virtual_fs::create_dir_all(&project).unwrap();
    for (name, file) in [(NETWORK, network(&example)), (TREE, tree(&example))] {
        let text = serde_json::to_string_pretty(&file).unwrap();
        virtual_fs::write_file(&project.join(name), text.as_bytes()).unwrap();
    }
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    virtual_fs::mount_project(&project);

    let count = number("NETWORKS_NPCS", 2000);
    let seconds = number("NETWORKS_SECONDS", 10);
    println!("{count} guards at 30 frames a second, {seconds} s after the alarm");
    for alike in [true, false] {
        for file in [TREE, NETWORK, TREE, NETWORK] {
            alarm(file, count, seconds, alike);
        }
    }
    println!("*Time for NPCs* is 8 ms a frame by default: walking 4 ms, deciding 1.5 ms.");
}

fn main() {
    // `cargo bench` passes `--bench`; `cargo test --all-targets` runs this too, without it.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    two_thousand_hear_one_alarm();
}
