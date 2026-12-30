//! The example level `examples/locked_armoury`, played without a window: a
//! guard with a Task Network unlocks the armoury, fetches the weapon, fires all
//! it has, raises the alarm and takes cover; and does not go to the armoury
//! once the key is gone. The level and the behavior are the shipped files; the
//! ground is the tests' own, as physics is not linked here.

mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::scene::RuntimeLevel;
use game::{FRAME, Game, NoScripts};
use npcs_plugin::npcs_component::budget;
use npcs_plugin::npcs_component::controller;
use npcs_plugin::npcs_component::npcs_behavior::cases;
use npcs_plugin::npcs_component::npcs_behavior::document::Behavior;
use npcs_plugin::npcs_component::watch::{self, Act, Debugging, Thoughts};
use pulsar_scene_model::SceneWorldExt;

struct Play {
    game: Game,
    /// The steps it has begun, each once in a row.
    took: Vec<String>,
}

impl Play {
    fn begin(project: &Path) -> Self {
        let mut game = Game::without_navmesh();
        game.field.load();
        RuntimeLevel::load_into(&project.join("scene/default.level"), &mut game.world)
            .expect("the example level loads");
        game.settle();
        let took = Vec::new();
        Self { game, took }
    }

    /// As the editor watches it, writing `values` first.
    fn watch(&mut self, values: &[(&str, &str)]) -> Thoughts {
        let acts = values.iter().map(|(value, text)| Act::Set {
            value: (*value).into(),
            text: (*text).into(),
        });
        let asked = Debugging {
            acts: acts.collect(),
            ..Debugging::default()
        };
        watch::debug(&mut self.game.world, "guard", &asked).unwrap_or_default()
    }

    fn until(&mut self, what: &str, mut holds: impl FnMut(&Thoughts) -> bool) -> Thoughts {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            self.game.frame();
            controller::look(&self.game.world, FRAME);
            controller::think(&mut self.game.world, &mut NoScripts, FRAME);
            let thoughts = self.watch(&[]);
            if self.took.last() != Some(&thoughts.doing) {
                self.took.push(thoughts.doing.clone());
            }
            if holds(&thoughts) {
                return thoughts;
            }
            let took = &self.took;
            assert!(Instant::now() < end, "{what}: {took:#?} {thoughts:#?}");
        }
    }

    fn away(&self, id: &str) -> f64 {
        let place = |id| self.game.at(self.game.world.entity_for(id).unwrap());
        let (a, b) = (place("guard"), place(id));
        (a.x - b.x).hypot(a.z - b.z)
    }
}

fn is_at(card: &'static str) -> impl FnMut(&Thoughts) -> bool {
    move |thoughts| thoughts.cards.iter().any(|id| id == card)
}

fn holds(thoughts: &Thoughts, id: &str) -> String {
    let value = thoughts.memory.iter().find(|(known, ..)| known == id);
    value.map(|(.., text)| text.clone()).unwrap_or_default()
}

#[test]
fn a_guard_unlocks_the_armoury_and_gives_up_only_when_nothing_is_left() {
    budget::take_the_time_it_needs();
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/locked_armoury");
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(&project);

    let file = project.join("behaviors/Guard.behavior");
    let file = engine_fs::virtual_fs::read_to_string(&file).unwrap();
    let behavior = Behavior::load(&file).unwrap();
    assert_eq!(behavior.cases.len(), 7);
    let tested = cases::run("behaviors/Guard.behavior", &behavior, &|_| None);
    assert_eq!(tested, Ok(()));

    let mut play = Play::begin(&project);
    let thoughts = play.until("a way through the door", is_at("to_door"));
    // The whole way is lit, and whoever watches is told why it is not another.
    for card in ["guard", "attack", "fetch", "reach", "unlock_first"] {
        assert!(thoughts.cards.iter().any(|id| id == card), "{thoughts:#?}");
    }
    for line in [
        "Attack, Shoot: needs Armed is yes",
        "Reach, Walk there: needs Armoury Open is yes",
    ] {
        assert!(
            thoughts.passed_over.iter().any(|told| told == line),
            "{thoughts:#?}"
        );
    }
    play.until("at the door", is_at("unlock"));
    assert!(play.away("armoury_door") < 1.6);
    play.until("at the weapon", is_at("pick_up"));
    assert!(play.away("weapon") < 1.6);
    play.until("firing", is_at("fire"));
    assert!(play.away("intruder") < 5.5);

    // It fires three times six shots and loads twice between.
    let thoughts = play.until("at the alarm", is_at("pull_alarm"));
    assert!(play.away("alarm") < 1.6);
    assert_eq!(holds(&thoughts, "ammo"), "0");
    assert_eq!(holds(&thoughts, "magazines"), "0");
    let times = |step: &str| play.took.iter().filter(|took| took.contains(step)).count();
    assert_eq!(times("Load a magazine"), 2, "{:#?}", play.took);
    assert_eq!(times("Fire"), 18, "{:#?}", play.took);
    play.until("in cover", is_at("take_cover"));

    // The key is lost on the way to the door: no step further, but the alarm.
    let mut play = Play::begin(&project);
    play.until("on its way to the door", is_at("to_door"));
    play.watch(&[("has_key", "no")]);
    play.until("at the alarm", is_at("pull_alarm"));
    let went = |step: &str| play.took.iter().any(|took| took.contains(step));
    assert!(!went("Unlock the door"), "{:#?}", play.took);
}
