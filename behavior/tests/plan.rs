//! What a Plan card decides, against a game that does as each test says.

use std::collections::BTreeMap;
use std::sync::Arc;

use npcs_behavior::document::Behavior;
use npcs_behavior::runner::{Begun, Did, Given, Host, LEFT_OUT, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef, Value, What};
use npcs_behavior::why;
use serde_json::{Value as Json, json};

/// Starts everything it is asked to and writes it down.
#[derive(Default)]
struct Game {
    log: Vec<String>,
    running: BTreeMap<u64, String>,
    /// Tasks that end at once, and how.
    at_once: BTreeMap<String, bool>,
    /// Metres to each object.
    metres: BTreeMap<u64, f64>,
    /// The states each search looked into.
    searched: Vec<usize>,
    replans: u32,
}

impl Host for Game {
    fn start(&mut self, run: RunId, _: Task<'_>, given: &Given) -> Begun {
        let Some((_, Value::Text(name))) = given.first() else {
            panic!("{given:?}");
        };
        self.log.push(format!("+{name}"));
        if let Some(&ok) = self.at_once.get(name) {
            return Begun::Done(ok);
        }
        self.running.insert(run.0, name.clone());
        Begun::Running
    }

    fn stop(&mut self, run: RunId) {
        let name = self
            .running
            .remove(&run.0)
            .expect("only what runs is stopped");
        self.log.push(format!("-{name}"));
    }

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        false
    }

    fn planned(&mut self, states: usize) {
        self.searched.push(states);
    }

    fn replanned(&mut self) {
        self.replans += 1;
    }

    fn distance(&self, to: &Value) -> Option<f64> {
        match to {
            Value::Object(object) => self.metres.get(object).copied(),
            _ => None,
        }
    }
}

struct Npc {
    runner: Runner,
    game: Game,
}

impl Npc {
    fn of(file: Json) -> Self {
        let tree = build(file);
        let mut runner = Runner::new(Arc::new(tree), 1);
        runner.watch(true);
        Self {
            runner,
            game: Game::default(),
        }
    }

    fn go(&mut self, seconds: f64) -> Vec<String> {
        self.runner.update(seconds, &mut self.game);
        std::mem::take(&mut self.game.log)
    }

    fn end(&mut self, name: &str, ok: bool) -> Vec<String> {
        let found = self
            .game
            .running
            .iter()
            .find(|(_, running)| *running == name);
        let run = *found
            .unwrap_or_else(|| panic!("{name} runs: {:?}", self.said()))
            .0;
        self.game.running.remove(&run);
        self.runner.finish(RunId(run), ok);
        self.go(0.0)
    }

    fn set(&mut self, name: &str, value: Value) -> Vec<String> {
        let slot = self.runner.slot(name).unwrap();
        self.runner.set(slot, value);
        self.go(0.0)
    }

    fn holds(&self, name: &str) -> Value {
        self.runner.memory()[self.runner.slot(name).unwrap()].clone()
    }

    fn said(&self) -> Vec<String> {
        let tree = self.runner.tree();
        let object = |bits: u64| bits.to_string();
        self.runner
            .decisions()
            .map(|decision| why::say(tree, decision, &object))
            .collect()
    }
}

fn parse(mut file: Json) -> Behavior {
    file["version"] = json!(1);
    serde_json::from_value(file).unwrap()
}

fn build(file: Json) -> tree::Tree {
    let (tree, problems) = tree::build("main", &parse(file), &|_| None);
    tree.unwrap_or_else(|| panic!("{problems:?}"))
}

/// A task the game knows by `name`, as an action.
fn action(name: &str, needs: Json, cost: u32, effects: Json) -> Json {
    json!({"kind": "send_event", "settings": {"name": name}, "conditions": needs,
           "action": {"cost": cost, "effects": effects}})
}

fn is(value: &str, is: &str, than: Json) -> Json {
    json!({"value": value, "is": is, "than": than})
}

/// The guard: go to the weapon, pick it up, attack. Patrols without a target.
fn guard(attack_is: &str) -> Json {
    json!({
        "memory": [
            {"id": "target", "name": "Target", "type": "object"},
            {"id": "weapon", "name": "Weapon", "type": "object", "default": 7},
            {"id": "armed", "name": "Armed", "type": "yes_no", "default": false},
            {"id": "there", "name": "At Weapon", "type": "yes_no", "default": false}
        ],
        "root": "top",
        "nodes": {
            "top": {"kind": "selector", "children": ["plan", "patrol"]},
            "patrol": {"kind": "send_event", "settings": {"name": "patrol"}},
            "plan": {
                "kind": "plan", "name": "Deal with intruder", "children": ["go", "take", "hit"],
                "goals": [{"id": "g", "name": "Intruder gone", "priority": 10,
                    "when": [{"value": "target", "is": "set"}],
                    "wants": [{"value": "target", "is": "not_set"}]}]
            },
            "go": action("go",
                json!([is("armed", "equal", json!(false)), {"value": "weapon", "is": "set"}]), 2,
                json!([{"value": "there", "do": "set", "to": true, "keep": "plan"}])),
            "take": action("take", json!([is("there", "equal", json!(true))]), 1,
                json!([{"value": "armed", "do": "set", "to": true}])),
            "hit": action("hit",
                json!([is("armed", "equal", json!(true)), {"value": "target", "is": "set"}]), 1,
                json!([{"value": "target", "do": "clear", "as": attack_is, "within": 1.0}]))
        }
    })
}

const INTRUDER: Value = Value::Object(99);

#[test]
fn it_fetches_a_weapon_and_attacks_until_the_intruder_is_gone() {
    let mut npc = Npc::of(guard("hoped"));
    assert_eq!(npc.go(0.0), ["+patrol"]);
    // Takes over with no condition on the card.
    assert_eq!(npc.set("Target", INTRUDER), ["-patrol", "+go"]);
    assert_eq!(npc.end("go", true), ["+take"]);
    assert_eq!(npc.holds("At Weapon"), Value::YesNo(true));
    assert_eq!(npc.end("take", true), ["+hit"]);
    assert_eq!(npc.holds("Armed"), Value::YesNo(true));
    // A miss is no failure.
    for _ in 0..5 {
        npc.go(1.0);
        assert_eq!(npc.end("hit", true), ["+hit"]);
    }
    assert!(!npc.said().iter().any(|line| line.contains("left out")));
    assert_eq!(npc.set("Target", Value::None), [] as [&str; 0]);
    assert_eq!(npc.end("hit", true), ["+patrol"]);
    assert_eq!(npc.holds("At Weapon"), Value::YesNo(false), "put back");
    assert_eq!(npc.holds("Armed"), Value::YesNo(true), "kept");
}

#[test]
fn losing_the_weapon_makes_it_fetch_one_again() {
    let mut npc = Npc::of(guard("hoped"));
    npc.go(0.0);
    npc.set("Target", INTRUDER);
    npc.end("go", true);
    npc.end("take", true);
    assert_eq!(npc.set("Armed", Value::YesNo(false)), ["-hit", "+go"]);
    assert!(
        npc.said()
            .iter()
            .any(|line| line.contains("planned again: what it knows changed"))
    );
}

#[test]
fn what_is_expected_and_never_comes_leaves_the_action_out() {
    let mut npc = Npc::of(guard("expected"));
    npc.go(0.0);
    npc.set("Armed", Value::YesNo(true));
    assert_eq!(npc.set("Target", INTRUDER), ["-patrol", "+hit"]);
    assert_eq!(npc.end("hit", true), [] as [&str; 0]);
    assert_eq!(npc.go(0.5), [] as [&str; 0], "it waits");
    assert_eq!(npc.go(0.6), ["+patrol"]);
    // No loop, and no search while nothing changes.
    for _ in 0..20 {
        assert_eq!(npc.go(0.1), [] as [&str; 0]);
    }
    assert_eq!(npc.go(LEFT_OUT), ["-patrol", "+hit"], "back");
    // Once it comes, in time, the plan is done.
    npc.end("hit", true);
    assert_eq!(npc.set("Target", Value::None), ["+patrol"]);
}

#[test]
fn a_change_that_leaves_the_plan_good_searches_nothing() {
    let mut npc = Npc::of(guard("hoped"));
    npc.go(0.0);
    npc.set("Target", INTRUDER);
    let plans = |npc: &Npc| {
        let all = npc.runner.decisions();
        all.filter(|it| matches!(it.what, Did::Planned { .. }))
            .count()
    };
    assert_eq!(plans(&npc), 1);
    for n in 0..20 {
        assert_eq!(npc.set("Target", Value::Object(100 + n)), [] as [&str; 0]);
        assert_eq!(npc.set("Weapon", Value::Object(200 + n)), [] as [&str; 0]);
    }
    assert_eq!(plans(&npc), 1);
}

#[test]
fn an_action_that_fails_is_planned_without() {
    let mut npc = Npc::of(guard("hoped"));
    npc.go(0.0);
    npc.set("Target", INTRUDER);
    assert_eq!(npc.end("go", false), ["+patrol"]);
    assert!(npc.said().iter().any(|line| line.contains("left out")));
}

#[test]
fn what_takes_no_time_and_gets_nowhere_does_not_go_on_for_ever() {
    let mut npc = Npc::of(guard("hoped"));
    npc.game.at_once.insert("hit".into(), true);
    npc.go(0.0);
    npc.set("Armed", Value::YesNo(true));
    let log = npc.set("Target", INTRUDER);
    let hits = log.iter().filter(|line| *line == "+hit").count();
    assert!(hits <= 8, "{log:?}");
}

#[test]
fn a_more_important_goal_takes_over() {
    let mut file = guard("hoped");
    file["memory"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "alarm", "name": "Alarm", "type": "yes_no", "default": false}));
    file["nodes"]["plan"]["goals"]
        .as_array_mut()
        .unwrap()
        .push(json!(
        {"id": "a", "name": "Quiet", "priority": 20,
         "wants": [{"value": "alarm", "is": "equal", "than": false}]}));
    file["nodes"]["plan"]["children"]
        .as_array_mut()
        .unwrap()
        .push(json!("hush"));
    file["nodes"]["hush"] = action(
        "hush",
        json!([]),
        1,
        json!([{"value": "alarm", "do": "set", "to": false}]),
    );
    let mut npc = Npc::of(file);
    npc.go(0.0);
    npc.set("Target", INTRUDER);
    assert_eq!(npc.set("Alarm", Value::YesNo(true)), ["-go", "+hush"]);
    assert_eq!(npc.end("hush", true), ["+go"]);
}

#[test]
fn the_nearer_of_two_is_chosen() {
    let file = json!({
        "memory": [
            {"id": "a", "name": "A", "type": "object", "default": 1},
            {"id": "b", "name": "B", "type": "object", "default": 2},
            {"id": "fed", "name": "Fed", "type": "yes_no", "default": false}
        ],
        "root": "plan",
        "nodes": {
            "plan": {"kind": "plan", "children": ["one", "two"], "goals": [{"id": "g",
                "wants": [{"value": "fed", "is": "equal", "than": true}]}]},
            "one": {"kind": "send_event", "settings": {"name": "one"},
                "action": {"cost": 1, "near": {"value": "a", "per_metre": 0.5},
                    "effects": [{"value": "fed", "do": "set", "to": true}]}},
            "two": {"kind": "send_event", "settings": {"name": "two"},
                "action": {"cost": 3, "near": {"value": "b"},
                    "effects": [{"value": "fed", "do": "set", "to": true}]}}
        }
    });
    let first = |a: f64, b: f64| {
        let mut npc = Npc::of(file.clone());
        npc.game.metres = [(1, a), (2, b)].into();
        npc.go(0.0)
    };
    assert_eq!(first(2.0, 2.0), ["+one"]);
    // A cheap action far away loses to a dearer one close by.
    assert_eq!(first(20.0, 2.0), ["+two"]);
}

#[test]
fn problems_are_said() {
    let mut file = guard("hoped");
    file["memory"][0]["filled_by"] = json!({"sense": "seen"});
    file["memory"][2].as_object_mut().unwrap().remove("default");
    file["nodes"]["hit"]["action"]["effects"][0]["as"] = json!("written");
    file["nodes"]["take"]["limits"] = json!({"repeat": 2});
    file["nodes"]["go"]["action"]["effects"] = json!([]);
    let (tree, problems) = tree::build("main", &parse(file), &|_| None);
    assert!(tree.is_none());
    let said = |part: &str| {
        problems
            .iter()
            .any(|problem| problem.message.contains(part))
    };
    for part in [
        "a sense keeps `Target`",
        "`Armed` begins as neither",
        "takes no repeat",
        "it changes nothing",
    ] {
        assert!(said(part), "{part}: {problems:?}");
    }
}

#[test]
fn a_goal_nothing_reaches_says_what_is_missing() {
    let mut file = guard("hoped");
    file["memory"][1].as_object_mut().unwrap().remove("default");
    let mut npc = Npc::of(file);
    npc.go(0.0);
    assert_eq!(npc.set("Target", INTRUDER), [] as [&str; 0]);
    let tree = npc.runner.tree().clone();
    let card = (0..tree.cards.len())
        .find(|&card| matches!(tree.cards[card].what, What::Plan(_)))
        .unwrap();
    let why = npc.runner.no_plan(card, 0).expect("it searched");
    let said = why::no_plan(&tree, card, why, &|bits| bits.to_string());
    assert!(said.contains("Weapon is set"), "{said}");
}
/// An effect no goal or condition reads is still seen when it comes.
#[test]
fn what_is_expected_is_seen_though_nothing_else_reads_it() {
    let mut file = guard("hoped");
    file["memory"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "heard", "name": "Heard", "type": "yes_no", "default": false}));
    file["nodes"]["go"]["action"]["effects"]
        .as_array_mut()
        .unwrap()
        .push(json!({"value": "heard", "do": "set", "to": true, "as": "expected", "within": 1.0}));
    let mut npc = Npc::of(file);
    npc.go(0.0);
    npc.set("Target", INTRUDER);
    assert_eq!(npc.end("go", true), [] as [&str; 0], "it waits");
    assert_eq!(npc.set("Heard", Value::YesNo(true)), ["+take"]);
}

#[test]
fn searches_and_replans_are_told_to_the_game() {
    let mut npc = Npc::of(guard("hoped"));
    npc.go(0.0);
    assert!(npc.game.searched.is_empty(), "no goal applies");
    npc.set("Target", INTRUDER);
    assert_eq!(npc.game.searched.len(), 1);
    assert!(npc.game.searched[0] > 0);
    assert_eq!(npc.game.replans, 0, "the first plan is none anew");
    npc.end("go", true);
    npc.end("take", true);
    npc.set("Armed", Value::YesNo(false));
    assert_eq!((npc.game.searched.len(), npc.game.replans), (2, 1));
}

#[test]
fn which_action_leads_to_which_is_read_from_the_card() {
    let tree = build(guard("hoped"));
    let card = tree
        .cards
        .iter()
        .position(|card| card.id == "plan")
        .unwrap();
    let What::Plan(plan) = &tree.cards[card].what else {
        panic!("no plan card");
    };
    let words = |bits| why::facts(&tree, card, bits, &|bits| bits.to_string());
    let leads = plan.leads();
    let to = |n: usize| -> Vec<(usize, Vec<String>)> {
        let all = leads[n].actions.iter();
        all.map(|&(to, bits)| (to, words(bits))).collect()
    };
    assert_eq!(to(0), [(1, vec!["At Weapon is yes".to_owned()])]);
    assert_eq!(to(1), [(2, vec!["Armed is yes".to_owned()])]);
    assert!(to(2).is_empty());
    assert!(leads[0].goals.is_empty() && leads[1].goals.is_empty());
    let reached: Vec<_> = leads[2]
        .goals
        .iter()
        .map(|&(g, bits)| (g, words(bits)))
        .collect();
    assert_eq!(reached, [(0, vec!["Target is not set".to_owned()])]);
    assert_eq!(words(leads[0].from_world), ["Armed is no", "Weapon is set"]);
    assert!(words(leads[1].from_world).is_empty());
    assert_eq!(words(leads[2].from_world), ["Target is set"]);
}
