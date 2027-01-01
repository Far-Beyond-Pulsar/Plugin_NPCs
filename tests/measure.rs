//! What simulating many whole NPCs costs the CPU a tick. A measurement, so
//! ignored:
//!
//! ```text
//! cargo test --release -p npcs_plugin --test measure -- --ignored --nocapture
//! ```

mod game;

use std::time::{Duration, Instant};

use character_plugin::CHARACTER_CLASS_NAME;
use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform};
use game::{FRAME, NoScripts};
use npcs_plugin::npcs_component::agent::{self, Status};
use npcs_plugin::npcs_component::controller::{self, Brain};
use npcs_plugin::npcs_component::{NavAgentComponent, NavmeshComponent, budget, build, navigation};
// Nothing names these, but their classes and systems are what a character is
// built from and stands and walks on.
use meshes_plugin as _;
use physics_plugin as _;
use pulsar_events::{EventHub, FlushPoint};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{
    ComponentPayload, ComponentRuntimeState, attach_value, place_component, tick_live_components,
};
use serde_json::json;
use skeletal_animation_plugin as _;

const COUNTS: [usize; 3] = [100, 1_000, 10_000];
/// Metres between neighbours where they begin, at every count.
const APART: f64 = 4.0;
/// Floor beyond the outermost, as far as one wanders and a little more.
const EDGE: f64 = 12.0;
/// Ticks before the measured ones: ten seconds of the game.
const WARM_UP: usize = 600;
/// Measured ticks.
const TICKS: usize = 300;

struct Level {
    world: World,
    hub: EventHub,
    state: ComponentRuntimeState,
    npcs: Vec<(Entity, Entity)>,
}

impl Level {
    fn new(count: usize) -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let mut level = Self {
            world,
            hub: EventHub::new(),
            state: ComponentRuntimeState::default(),
            npcs: Vec::new(),
        };
        let row = (count as f64).sqrt().ceil() as usize;
        let half = (row - 1) as f64 * APART / 2.0;
        let floor = (half + EDGE) as f32;
        let ground = level.object("floor".into(), [0.0, -0.5, 0.0]);
        level.place(
            ground,
            "ColliderComponent",
            json!({ "half_extents": [floor, 0.5, floor] }),
        );
        let home = level.object("navmesh".into(), [0.0; 3]);
        let covers = NavmeshComponent {
            size: [2.0 * floor, 10.0, 2.0 * floor],
            ..NavmeshComponent::default()
        };
        attach_value(&mut level.world, home, covers).expect("a navmesh");
        level.settle();
        for n in 0..count {
            let x = (n % row) as f64 * APART - half;
            let z = (n / row) as f64 * APART - half;
            let object = level.object(format!("npc{n}"), [x, 0.95, z]);
            level.place(object, CHARACTER_CLASS_NAME, json!({}));
            let agent = attach_value(&mut level.world, object, NavAgentComponent::default())
                .expect("an agent");
            // With it come its senses and what others sense of it.
            level.place(
                object,
                "AiControllerComponent",
                json!({ "behavior_asset": "wander.behavior" }),
            );
            level.npcs.push((object, agent));
        }
        level
    }

    fn object(&mut self, name: String, position: [f64; 3]) -> Entity {
        let named = SpawnObject::new(name.as_str()).with_id(name.as_str());
        let object = self.world.spawn_object(named).expect("an object");
        let mut at = self.world.get_mut::<Transform>(object).expect("placed");
        at.get_mut().position = position;
        drop(at);
        object
    }

    fn place(&mut self, on: Entity, class: &str, properties: serde_json::Value) {
        let new = NewInstance::new(class);
        let payload = ComponentPayload::Json(properties);
        place_component(&mut self.world, on, new, payload).expect(class);
    }

    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(600);
        build::play(&mut self.world);
        while navigation::of(&self.world).is_none_or(|n| n.read().is_arriving()) {
            assert!(Instant::now() < until, "the navmesh never settled");
            std::thread::sleep(Duration::from_millis(5));
            build::play(&mut self.world);
        }
    }

    /// One tick of the game: its navigation, its systems (agents, characters,
    /// physics), and what NPCs see and decide. How long each of the three took.
    fn tick(&mut self) -> [Duration; 3] {
        let started = Instant::now();
        build::play(&mut self.world);
        let navigation = started.elapsed();
        let started = Instant::now();
        tick_live_components(&mut self.world, &self.hub, FRAME, 1, &mut self.state);
        self.hub.flush(FlushPoint::AfterSystems);
        let systems = started.elapsed();
        let started = Instant::now();
        controller::look(&self.world, FRAME);
        controller::think(&mut self.world, &mut NoScripts, FRAME);
        [navigation, systems, started.elapsed()]
    }

    fn position(&self, object: Entity) -> [f64; 3] {
        self.world
            .get::<Transform>(object)
            .expect("placed")
            .load()
            .position
    }
}

fn ms(mut all: Vec<Duration>, share: f64) -> f64 {
    all.sort();
    all[((all.len() - 1) as f64 * share) as usize].as_secs_f64() * 1000.0
}

fn run(count: usize, time: &str) {
    let mut level = Level::new(count);
    let begun: Vec<[f64; 3]> = level.npcs.iter().map(|n| level.position(n.0)).collect();
    for _ in 0..WARM_UP {
        level.tick();
    }
    let ticks: Vec<[Duration; 3]> = (0..TICKS).map(|_| level.tick()).collect();
    let part = |n: usize| ms(ticks.iter().map(|tick| tick[n]).collect(), 0.5);
    let whole: Vec<Duration> = ticks.iter().map(|tick| tick.iter().sum()).collect();
    let behaving = level.world.query::<&Brain>();
    let behaving = behaving.filter(|(_, brain)| brain.file() == "wander.behavior");
    let behaving = behaving.count();
    let walking = level.npcs.iter();
    let walking = walking
        .filter(|n| agent::status(&level.world, n.1) == Status::Moving)
        .count();
    let gone = level.npcs.iter().zip(&begun).filter(|(npc, from)| {
        let at = level.position(npc.0);
        (at[0] - from[0]).hypot(at[2] - from[2]) > 0.5
    });
    let gone = gone.count();
    println!(
        "| {count} | {time} | {behaving} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {walking} | {gone} |",
        part(0),
        part(1),
        part(2),
        ms(whole.clone(), 0.5),
        ms(whole, 0.95),
    );
    // A fall through the floor would make the ticks cheaper than they are.
    let stand = level.npcs.iter().all(|n| level.position(n.0)[1] > 0.5);
    assert!(stand, "somebody fell");
    assert!(walking > 0 && gone > 0, "nobody walks");
}

/// CPU time a tick of 1/60 s for 100, 1000 and 10000 whole NPCs, as a markdown
/// table.
///
/// The level: one flat box collider and a navmesh built from it while the game
/// plays; no walls. The NPCs start on a square grid 4 m apart, so the floor
/// grows with their number and their density stays the same.
///
/// Each NPC is one object with a `CharacterComponent` (with it its capsule
/// character controller, moved by the character's system and stepped by
/// physics, and a skeletal mesh and an animator), a `NavAgentComponent`, an `AiControllerComponent` and the senses and
/// noticeability that it brings. Each runs the shipped Wander behaviour: walk
/// to a random place within 10 m of home, rest 3 s (varied by 1.5 s), again.
/// The skeletal mesh and animator have no asset, so nothing is skinned, drawn
/// or animated. No input plugin is linked, and there is no player or viewer: to
/// the NPC plugin all are far off.
///
/// A tick is the navigation upkeep (`build::play`), the component systems
/// (`tick_live_components`: agents, characters, physics) and then looking and
/// deciding (`controller::look` and `think`), run back to back with no sleeping
/// between ticks. After 600 ticks of warming up, 300 are measured: the median
/// of each part and of the whole, and the whole that one tick in 20 exceeds, in
/// milliseconds of wall-clock time (work spread over cores counts once).
///
/// First with the project's default *Time for NPCs* (8 ms a frame, which puts
/// off looking and deciding that does not fit), then with no limit, so that
/// every NPC that is due is served in the tick. Counted after the measured
/// ticks: how many run the behaviour (`behaving`), how many are on their way,
/// and how many are more than half a metre from where they began.
#[test]
#[ignore = "a measurement, for a release build"]
fn whole_npcs() {
    let project = std::env::temp_dir().join(format!("npc_measure_{}", std::process::id()));
    std::fs::create_dir_all(&project).unwrap();
    let wander = include_str!("../assets/behaviors/Wander.behavior");
    std::fs::write(project.join("wander.behavior"), wander).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(&project);

    println!();
    println!(
        "| NPCs | time for NPCs | behaving | navigation ms | systems ms | looking and deciding ms \
         | tick ms | tick ms, 95th percentile | on their way | have moved |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for count in COUNTS {
        run(count, "8 ms");
    }
    // For the rest of this process: there is no taking it back.
    budget::take_the_time_it_needs();
    for count in COUNTS {
        run(count, "no limit");
    }

    engine_fs::virtual_fs::unmount_project(&project);
    let _ = std::fs::remove_dir_all(&project);
}
