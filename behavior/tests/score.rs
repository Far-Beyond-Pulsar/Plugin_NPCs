//! What a Best Score card runs.

use std::collections::BTreeMap;
use std::sync::Arc;

use npcs_behavior::document::Behavior;
use npcs_behavior::runner::{Begun, Given, Host, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef, Value};
use npcs_behavior::why;
use serde_json::json;

#[derive(Default)]
struct Game {
    log: Vec<String>,
    running: BTreeMap<u64, String>,
}

impl Host for Game {
    fn start(&mut self, run: RunId, _: Task<'_>, given: &Given) -> Begun {
        let Some((_, Value::Text(name))) = given.first() else {
            panic!("{given:?}");
        };
        self.log.push(format!("+{name}"));
        self.running.insert(run.0, name.clone());
        Begun::Running
    }

    fn stop(&mut self, run: RunId) {
        let name = self.running.remove(&run.0).expect("only what runs stops");
        self.log.push(format!("-{name}"));
    }

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        true
    }
}

fn runner() -> Runner {
    let behavior: Behavior = serde_json::from_value(json!({
        "version": 1,
        "memory": [
            {"id": "h", "name": "Hunger", "type": "number", "default": 50},
            {"id": "f", "name": "Fear", "type": "number", "default": 0}
        ],
        "root": "top",
        "nodes": {
            "top": {"kind": "best_score", "children": ["eat", "flee"],
                    "settings": {"margin": 0.1}},
            "eat": {"kind": "send_event", "settings": {"name": "eat"},
                    "score": {"value": {"memory": "h"}, "curve": [[0, 0], [100, 1]]}},
            "flee": {"kind": "send_event", "settings": {"name": "flee"},
                     "score": {"value": {"memory": "f"}}}
        }
    }))
    .unwrap();
    let (tree, problems) = tree::build("main", &behavior, &|_| None);
    assert!(problems.is_empty(), "{problems:?}");
    Runner::new(Arc::new(tree.unwrap()), 1)
}

fn go(runner: &mut Runner, game: &mut Game) -> Vec<String> {
    runner.update(0.0, game);
    std::mem::take(&mut game.log)
}

#[test]
fn the_best_runs_and_a_close_one_does_not_take_over() {
    let (mut runner, mut game) = (runner(), Game::default());
    assert_eq!(go(&mut runner, &mut game), ["+eat"]);
    let fear = runner.slot("Fear").unwrap();
    // 0.55 against 0.5 is within the margin, however often it wavers.
    for value in [0.55, 0.45, 0.59, 0.5] {
        runner.set(fear, Value::Number(value));
        assert_eq!(go(&mut runner, &mut game), [] as [&str; 0]);
    }
    runner.set(fear, Value::Number(0.9));
    assert_eq!(go(&mut runner, &mut game), ["-eat", "+flee"]);
    assert_eq!(
        why::scores(&runner),
        [("eat".into(), "0.5".into()), ("flee".into(), "0.9".into())]
    );
    runner.set(fear, Value::Number(0.45));
    assert_eq!(go(&mut runner, &mut game), [] as [&str; 0]);
    runner.set(fear, Value::Number(0.0));
    assert_eq!(go(&mut runner, &mut game), ["-flee", "+eat"]);
}
