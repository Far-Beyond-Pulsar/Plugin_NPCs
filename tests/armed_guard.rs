//! The example level `examples/armed_guard`, played without a window: a guard
//! with no weapon fetches one and then attacks, and plans again when the
//! weapon is taken away. The level and the behavior are the shipped files; the
//! ground is the tests' own, as physics is not linked here.

mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::RuntimeLevel;
use game::{FRAME, Game, NoScripts};
use npcs_plugin::npcs_component::controller::{self, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use npcs_plugin::npcs_component::watch::{self, Act, Debugging, Thoughts};
use npcs_plugin::npcs_component::{ActivitySpotComponent, budget};
use pulsar_scene_model::SceneWorldExt;
use pulsar_scene_model::attachments;
use pulsar_scenedb::Entity;

struct Play {
    game: Game,
    guard: Entity,
}

impl Play {
    fn frame(&mut self) {
        self.game.frame();
        controller::look(&self.game.world, FRAME);
        controller::think(&mut self.game.world, &mut NoScripts, FRAME);
    }

    fn thoughts(&mut self) -> Thoughts {
        // Looking is what makes it keep its decisions.
        watch::look(&mut self.game.world, "guard").unwrap_or_default()
    }

    fn holds(&self, name: &str) -> Value {
        let found = self.game.world.query::<&Brain>().find_map(|(_, brain)| {
            let runner = brain.runner.as_ref()?;
            Some(runner.memory()[runner.slot(name)?].clone())
        });
        found.unwrap_or_default()
    }

    /// The guard's clock, as its decisions are stamped.
    fn clock(&self) -> f64 {
        let runners = self.game.world.query::<&Brain>();
        let mut clocks = runners.filter_map(|(_, brain)| Some(brain.runner.as_ref()?.now()));
        clocks.next().unwrap_or_default()
    }

    /// How far the guard is from the object `id`, across the ground.
    fn away(&self, id: &str) -> f64 {
        let object = self.game.world.entity_for(id).unwrap();
        let (a, b) = (self.game.at(self.guard), self.game.at(object));
        (a.x - b.x).hypot(a.z - b.z)
    }

    /// The action it is at, by its card.
    fn is_at(&mut self, card: &str) -> bool {
        self.thoughts().cards.iter().any(|id| id == card)
    }

    fn until(&mut self, what: &str, seconds: f64, mut holds: impl FnMut(&mut Self) -> bool) {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while !holds(self) {
            assert!(
                Instant::now() < end,
                "{what}: not within {seconds} s: {:#?}",
                self.thoughts()
            );
            self.frame();
        }
    }

    /// Whether it said `line` at or after `since` of its own clock.
    fn said(&mut self, since: f64, line: &str) -> bool {
        let decided = self.thoughts().decided;
        decided
            .iter()
            .any(|(at, said)| *at >= since && said.contains(line))
    }

    /// Write a memory value as *Watch* does.
    fn set(&mut self, value: &str, text: &str) {
        let asked = Debugging {
            acts: vec![Act::Set {
                value: value.into(),
                text: text.into(),
            }],
            ..Debugging::default()
        };
        watch::debug(&mut self.game.world, "guard", &asked).expect("the guard has a mind");
    }
}

const ARMED: Value = Value::YesNo(true);
const UNARMED: Value = Value::YesNo(false);
/// The id of `Armed` in the behavior.
const ARMED_ID: &str = "m3";
const CHANGED: &str = "planned again: what it knows changed";

#[test]
fn a_guard_fetches_a_weapon_attacks_and_replans_without_it() {
    budget::take_the_time_it_needs();
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/armed_guard");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(&project);

    let mut game = Game::without_navmesh();
    game.field.load();
    RuntimeLevel::load_into(&project.join("scene/default.level"), &mut game.world)
        .expect("the example level loads");
    game.settle();
    let guard = game
        .world
        .entity_for("guard")
        .expect("the level has a guard");
    let mut play = Play { game, guard };

    // No branch says to fetch a weapon first: the plan does.
    play.until("a plan", 20.0, |play| {
        play.thoughts().plans.iter().any(|plan| {
            ["Intruder gone", "Go to the weapon", "Pick it up", "Attack"]
                .iter()
                .all(|part| plan.contains(part))
        })
    });
    assert_eq!(play.holds("Armed"), UNARMED);
    play.until("at the weapon", 20.0, |play| play.away("weapon") < 1.5);
    play.until("armed", 5.0, |play| play.holds("Armed") == ARMED);
    play.until("at the intruder", 20.0, |play| play.away("intruder") < 2.2);
    assert!(play.is_at("attack"));

    // Disarmed while it attacks: back for the weapon.
    let since = play.clock();
    play.set(ARMED_ID, "no");
    play.until("it plans again", 5.0, |play| play.said(since, CHANGED));
    play.until("on its way to the weapon", 5.0, |play| play.is_at("go"));
    play.until("armed again", 30.0, |play| play.holds("Armed") == ARMED);
    play.until("at the intruder again", 20.0, |play| {
        play.away("intruder") < 2.2
    });

    // Disarmed again, and then the weapon itself goes while it is on its way.
    play.set(ARMED_ID, "no");
    play.until("on its way to the weapon", 5.0, |play| play.is_at("go"));
    (0..30).for_each(|_| play.frame());
    assert!(play.away("weapon") > 3.0, "still on its way");
    let weapon = play.game.world.entity_for("weapon").unwrap();
    let spot =
        attachments::enabled_components_of::<ActivitySpotComponent>(&play.game.world, weapon)
            .first()
            .map(|&(instance, _)| instance)
            .expect("the weapon is a spot");
    let since = play.clock();
    attachments::detach(&mut play.game.world, spot);
    play.until("it gives up", 5.0, |play| {
        play.holds("Weapon") == Value::None && play.thoughts().plans.is_empty()
    });
    assert!(play.said(since, CHANGED), "{:#?}", play.thoughts());
    assert_eq!(play.holds("Armed"), UNARMED);
    assert!(!play.is_at("go"));

    // Put back, it is fetched.
    pulsar_world_registry::attach_value(
        &mut play.game.world,
        weapon,
        ActivitySpotComponent::default(),
    )
    .unwrap();
    play.until("armed with it", 30.0, |play| play.holds("Armed") == ARMED);
}
