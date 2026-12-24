//! What a tree decides, against a game that does as each test says.

use std::collections::BTreeMap;
use std::sync::Arc;

use npcs_behavior::document::Behavior;
use npcs_behavior::runner::{Begun, Did, Given, Host, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef, Value};
use npcs_behavior::why;
use serde_json::{Value as Json, json};

/// Starts everything it is asked to and writes it down.
#[derive(Default)]
struct Game {
    log: Vec<String>,
    running: BTreeMap<u64, String>,
    /// Tasks that end at once, and how.
    at_once: BTreeMap<String, bool>,
    /// What condition graphs answer.
    answers: BTreeMap<String, bool>,
}

impl Host for Game {
    fn start(&mut self, run: RunId, task: Task<'_>, given: &Given) -> Begun {
        let name = match task {
            Task::Built(_) => match given.iter().find(|(id, _)| id == "name").or(given.first()) {
                Some((_, Value::Text(name))) => name.clone(),
                other => format!("{other:?}"),
            },
            Task::Graph(graph) => format!(
                "{}{:?}",
                graph.task,
                given
                    .iter()
                    .map(|(_, value)| value.clone())
                    .collect::<Vec<_>>()
            ),
        };
        self.log.push(format!("+{name}"));
        if let Some(&ok) = self.at_once.get(&name) {
            return Begun::Done(ok);
        }
        self.running.insert(run.0, name);
        Begun::Running
    }

    fn stop(&mut self, run: RunId) {
        let name = self
            .running
            .remove(&run.0)
            .expect("only what runs is stopped");
        self.log.push(format!("-{name}"));
    }

    fn ask(&mut self, graph: &GraphRef, _: &Given) -> bool {
        self.answers.get(&graph.task).copied().unwrap_or(false)
    }
}

struct Npc {
    runner: Runner,
    game: Game,
}

impl Npc {
    fn of(file: Json) -> Self {
        Self::with(file, &|_| None)
    }

    fn with(mut file: Json, open: &dyn Fn(&str) -> Option<Behavior>) -> Self {
        file["version"] = json!(1);
        let behavior: Behavior = serde_json::from_value(file).unwrap();
        let (tree, problems) = tree::build("main", &behavior, open);
        let runner = Runner::new(Arc::new(tree.unwrap_or_else(|| panic!("{problems:?}"))), 1);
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
        let run = *self
            .game
            .running
            .iter()
            .find(|(_, running)| *running == name)
            .unwrap_or_else(|| panic!("{name} runs"))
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
}

/// A task that the game knows by `name`.
fn say(name: &str) -> Json {
    json!({"kind": "send_event", "settings": {"name": name}})
}

fn with(mut card: Json, more: Json) -> Json {
    card.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    card
}

/// Fight while there is a target, else look around, then patrol.
fn guard() -> Npc {
    Npc::of(json!({
        "memory": [{"id": "m1", "name": "Target", "type": "object"}],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "selector", "children": ["n2", "n5"]},
            "n2": {"kind": "sequence", "children": ["n3", "n4"], "conditions": [{"value": "m1", "is": "set", "on_change": "both"}]},
            "n3": say("chase"), "n4": say("swing"),
            "n5": {"kind": "sequence", "children": ["n6", "n7"]},
            "n6": say("walk"), "n7": say("look"),
        }
    }))
}

#[test]
fn a_guard_patrols_fights_and_goes_back() {
    let mut guard = guard();
    assert_eq!(guard.go(0.1), ["+walk"]);
    assert_eq!(guard.go(5.0), Vec::<String>::new(), "nothing to decide");
    assert_eq!(guard.end("walk", true), ["+look"]);
    assert_eq!(guard.set("Target", Value::Object(7)), ["-look", "+chase"]);
    assert_eq!(guard.set("Target", Value::Object(8)), Vec::<String>::new());
    assert_eq!(guard.end("chase", true), ["+swing"]);
    assert_eq!(guard.set("Target", Value::None), ["-swing", "+walk"]);
    // A failed fight falls through, and does not begin again by itself.
    assert_eq!(guard.set("Target", Value::Object(7)), ["-walk", "+chase"]);
    assert_eq!(guard.end("chase", false), ["+walk"]);
    assert_eq!(guard.go(1.0), Vec::<String>::new());
}

#[test]
fn a_cooldown_ends_and_the_branch_takes_over_again() {
    let mut npc = Npc::of(json!({
        "memory": [{"id": "m1", "name": "Hot", "type": "yes_no", "default": true}],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "selector", "children": ["n2", "n3"]},
            "n2": with(say("hit"), json!({"limits": {"cooldown": 2.0},
                "conditions": [{"value": "m1", "is": "equal", "than": true, "on_change": "take_over"}]})),
            "n3": say("wait"),
        }
    }));
    assert!(npc.runner.is_due(0.0), "it has not begun");
    assert_eq!(npc.go(0.1), ["+hit"]);
    assert!(!npc.runner.is_due(60.0), "nothing to decide");
    // Done: from the top again, where it is still cooling down.
    assert_eq!(npc.end("hit", true), ["+wait"]);
    let due = [1.5, 1.9, 2.1].map(|seconds| npc.runner.is_due(seconds));
    assert_eq!(due, [false, false, true]);
    assert_eq!(npc.go(1.5), Vec::<String>::new());
    assert_eq!(npc.go(0.6), ["-wait", "+hit"]);
}

#[test]
fn limits_and_together() {
    let mut npc = Npc::of(json!({
        "root": "n1",
        "nodes": {
            "n1": {"kind": "sequence", "children": ["n2", "n3", "n4", "n7"]},
            "n2": with(say("twice"), json!({"limits": {"repeat": 2}})),
            "n3": with(say("slow"), json!({"limits": {"time_limit": 1.0, "ignore_failure": true}})),
            "n4": {"kind": "together", "settings": {"until": "first"}, "children": ["n5", "n6"]},
            "n5": say("a"), "n6": say("b"),
            "n7": with(say("not"), json!({"limits": {"invert": true}})),
        }
    }));
    assert_eq!(npc.go(0.1), ["+twice"]);
    assert_eq!(npc.end("twice", true), ["+twice"]);
    assert_eq!(npc.end("twice", true), ["+slow"]);
    assert_eq!(npc.go(1.1), ["-slow", "+a", "+b"]);
    assert_eq!(npc.end("b", true), ["-a", "+not"]);
    assert_eq!(
        npc.end("not", true),
        ["+twice"],
        "it failed, so the tree did"
    );
}

#[test]
fn waits_and_side_graphs_keep_time() {
    let mut npc = Npc::of(json!({
        "memory": [{"id": "m1", "name": "Count", "type": "number", "default": 3}],
        "tasks": [
            {"id": "t1", "name": "Look", "params": [{"id": "p", "name": "P", "type": "number"}]},
            {"id": "c1", "name": "Ready", "kind": "condition"},
        ],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "selector", "children": ["n2", "n3"]},
            "n2": with(say("go"), json!({"conditions": [{"graph": "c1", "on_change": "both"}]})),
            "n3": {"kind": "sequence", "children": ["n4", "n5"]},
            "n4": {"kind": "wait", "settings": {"seconds": 2},
                "meanwhile": [{"task": "t1", "every": 1.0, "params": {"p": {"memory": "m1"}}}]},
            "n5": {"kind": "set_value", "settings": {"value": "m1", "to": 9}},
        }
    }));
    npc.game.at_once.insert("t1[Number(3.0)]".into(), true);
    assert_eq!(npc.go(0.0), ["+t1[Number(3.0)]"]);
    assert_eq!(npc.go(0.5), Vec::<String>::new());
    assert_eq!(npc.go(0.6), ["+t1[Number(3.0)]"]);
    // Two seconds are over: the value is set and the tree begins again.
    assert_eq!(npc.go(0.95), ["+t1[Number(9.0)]"]);
    npc.game.answers.insert("c1".into(), true);
    assert_eq!(npc.go(0.3), ["-t1[Number(9.0)]", "+go"]);
    npc.game.answers.insert("c1".into(), false);
    assert_eq!(npc.go(0.3).first().map(String::as_str), Some("-go"));
}

#[test]
fn a_behavior_inside_a_behavior_has_its_own_memory() {
    let inner: Behavior = serde_json::from_value(json!({
        "version": 1,
        "memory": [{"id": "m1", "name": "Who", "type": "object"}, {"id": "m2", "name": "Times", "type": "integer"}],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "sequence", "children": ["n2", "n3"]},
            "n2": {"kind": "look_at", "settings": {"at": {"memory": "m1"}}},
            "n3": {"kind": "set_value", "settings": {"value": "m2", "to": 4}},
        }
    }))
    .unwrap();
    let mut npc = Npc::with(
        json!({
            "memory": [{"id": "m1", "name": "Other", "type": "integer"}, {"id": "m9", "name": "Target", "type": "object"}],
            "root": "n1",
            "nodes": {
                "n1": {"kind": "sequence", "children": ["n2", "n3"]},
                "n2": {"kind": "run_behavior", "settings": {"behavior": "inner"}, "params": {"m1": {"memory": "m9"}}},
                "n3": say("after"),
            }
        }),
        &|name| (name == "inner").then(|| inner.clone()),
    );
    assert_eq!(npc.runner.slot("Who"), None, "it is not this behavior's");
    npc.set("Target", Value::Object(5));
    assert_eq!(npc.runner.tree().cards[2].id, "n2/n1");
    let looking = r#"Some(("at", Object(5)))"#;
    assert_eq!(
        npc.end(&npc.game.running.values().next().unwrap().clone(), true),
        ["+after"],
        "{looking}"
    );
    assert_eq!(npc.runner.memory()[3], Value::Integer(4));

    let itself: Behavior = serde_json::from_value(json!({"version": 1, "root": "n1",
        "nodes": {"n1": {"kind": "run_behavior", "settings": {"behavior": "inner"}}}}))
    .unwrap();
    let (tree, problems) = tree::build("main", &itself, &|_| Some(itself.clone()));
    assert!(
        tree.is_none() && problems[0].message.contains("running itself"),
        "{problems:?}"
    );
}

#[test]
fn a_tree_that_never_waits_is_held_and_reported() {
    let mut npc = Npc::of(json!({
        "root": "n1",
        "nodes": {"n1": with(say("spin"), json!({"limits": {"repeat": 0}}))}
    }));
    npc.runner.watch(true);
    npc.game.at_once.insert("spin".into(), true);
    assert!(npc.go(0.1).len() <= 256);
    assert!(npc.runner.is_too_busy());
    assert_eq!(
        npc.runner.decisions().last().map(|decision| decision.what),
        Some(Did::TooBusy)
    );
    assert!(!npc.go(0.1).is_empty(), "it goes on");
}

#[test]
fn it_says_what_it_decided_and_why_not_the_rest() {
    let fight = with(
        say("fight"),
        json!({"name": "Fight", "conditions": [{"value": "m1", "is": "set", "on_change": "both"}]}),
    );
    let mut npc = Npc::of(json!({
        "memory": [{"id": "m1", "name": "Target", "type": "object"}],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "selector", "children": ["n2", "n3"]},
            "n2": fight,
            "n3": with(say("patrol"), json!({"name": "Patrol"})),
        }
    }));
    let name = |object: u64| format!("Player {object}");
    npc.runner.watch(true);
    npc.go(0.1);
    assert_eq!(
        why::not_yet(&npc.runner, &name),
        ["Fight needs Target is set"]
    );
    npc.set("Target", Value::Object(3));
    assert!(why::not_yet(&npc.runner, &name).is_empty());
    assert_eq!(why::value(&npc.runner.memory()[0], &name), "Player 3");
    let said = npc.runner.decisions();
    let said: Vec<_> = said
        .map(|it| why::say(npc.runner.tree(), it, &name))
        .collect();
    assert_eq!(
        said,
        [
            "Selector began",
            "Fight was passed over: it needs Target is set",
            "Patrol began",
            "Target changed",
            "Patrol made way for Fight",
            "Fight began",
        ]
    );
}

#[test]
fn problems_name_their_card() {
    let behavior: Behavior = serde_json::from_value(json!({
        "version": 1,
        "memory": [{"id": "m1", "name": "Count", "type": "number"}],
        "root": "n1",
        "nodes": {
            "n1": {"kind": "selector", "children": ["n2", "n3", "n4", "n9", "n6"]},
            "n2": {"kind": "move_to"},
            "n3": {"kind": "move_to", "settings": {"to": {"memory": "m1"}}},
            "n4": {"kind": "graph", "task": "gone"},
            "n5": {"kind": "wait"},
            "n6": {"kind": "dance"},
        }
    }))
    .unwrap();
    let (tree, problems) = tree::build("main", &behavior, &|_| None);
    assert!(tree.is_none());
    let said: Vec<String> = problems
        .iter()
        .map(|p| format!("{}: {}", p.node.as_deref().unwrap_or("-"), p.message))
        .collect();
    assert_eq!(
        said,
        [
            "n2: To is not filled in",
            "n3: To cannot be `Count`: it holds something else",
            "n4: the task it runs is gone",
            "n1: the card `n9` it leads to is gone",
            "n6: nothing here knows how to run `dance`",
            "n5: nothing leads to this card, so it never runs",
        ]
    );
}

#[test]
fn random_play_never_leaves_a_task_behind() {
    // Every kind of ordering, conditions and limits, poked at random.
    for seed in 0..200u64 {
        let mut npc = Npc::of(json!({
            "memory": [{"id": "a", "name": "A", "type": "number"}, {"id": "b", "name": "B", "type": "yes_no"}],
            "root": "n1",
            "nodes": {
                "n1": {"kind": "selector", "children": ["n2", "n5", "n9"]},
                "n2": {"kind": "sequence", "children": ["n3", "n4"], "limits": {"cooldown": 0.7},
                    "conditions": [{"value": "a", "is": "more", "than": 0.5, "on_change": "both"}]},
                "n3": say("x"), "n4": with(say("y"), json!({"limits": {"time_limit": 0.4, "repeat": 3}})),
                "n5": {"kind": "together", "children": ["n6", "n7", "n8"],
                    "conditions": [{"value": "b", "is": "equal", "than": true, "on_change": "both"}]},
                "n6": say("p"), "n7": {"kind": "wait", "settings": {"seconds": 0.5, "vary": 0.4}}, "n8": say("q"),
                "n9": {"kind": "pick_one", "children": ["n10", "n11"]},
                "n10": with(say("r"), json!({"weight": 3, "limits": {"cooldown": 1.0}})), "n11": say("s"),
            }
        }));
        npc.runner = Runner::new(npc.runner.tree().clone(), seed);
        let mut random = seed * 7919 + 1;
        let mut next = |below: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) % below
        };
        for _ in 0..200 {
            match next(4) {
                0 => _ = npc.set("A", Value::Number(next(3) as f64 / 2.0)),
                1 => _ = npc.set("B", Value::YesNo(next(2) == 0)),
                2 if !npc.game.running.is_empty() => {
                    let which = next(npc.game.running.len() as u64) as usize;
                    let name = npc.game.running.values().nth(which).unwrap().clone();
                    npc.end(&name, next(3) > 0);
                }
                _ => _ = npc.go(0.1),
            }
            assert!(
                !npc.game.running.is_empty() || npc.runner.is_active(0) || !npc.go(0.0).is_empty(),
                "seed {seed}: it stands still"
            );
            let cards = npc.runner.tree().cards.len();
            for card in 1..cards {
                let parent = npc.runner.tree().cards[card].parent.unwrap();
                assert!(
                    !npc.runner.is_active(card) || npc.runner.is_active(parent),
                    "seed {seed}: card {card} without its parent"
                );
            }
        }
        npc.runner.stop(&mut npc.game);
        assert!(
            npc.game.running.is_empty(),
            "seed {seed}: {:?}",
            npc.game.running
        );
    }
}
