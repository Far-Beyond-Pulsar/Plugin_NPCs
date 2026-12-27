//! Breakpoints on cards.

use std::sync::Arc;

use npcs_behavior::document::Behavior;
use npcs_behavior::runner::{Begun, Given, Host, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef};
use serde_json::json;

#[derive(Default)]
struct Game(Vec<RunId>);

impl Host for Game {
    fn start(&mut self, run: RunId, _: Task<'_>, _: &Given) -> Begun {
        self.0.push(run);
        Begun::Running
    }

    fn stop(&mut self, _: RunId) {}

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        true
    }
}

#[test]
fn it_holds_before_a_card_and_steps_one_start_at_a_time() {
    let behavior: Behavior = serde_json::from_value(json!({
        "version": 1,
        "root": "top",
        "nodes": {
            "top": {"kind": "sequence", "children": ["a", "b"]},
            "a": {"kind": "send_event", "settings": {"name": "a"}},
            "b": {"kind": "send_event", "settings": {"name": "b"}}
        }
    }))
    .unwrap();
    let tree = Arc::new(tree::build("main", &behavior, &|_| None).0.unwrap());
    let (top, a, b) = (0, 1, 2);
    let mut runner = Runner::new(tree, 1);
    let mut game = Game::default();
    runner.set_breakpoints([a].into());
    runner.update(0.0, &mut game);
    assert_eq!(runner.held(), Some(a));
    assert!(runner.is_active(top) && !runner.is_active(a));
    assert!(!runner.is_due(10.0));
    runner.update(10.0, &mut game);
    assert!(game.0.is_empty(), "nothing goes on while it is held");

    runner.step();
    runner.update(0.0, &mut game);
    assert_eq!((runner.held(), game.0.len()), (None, 1));
    assert!(runner.is_active(a));

    runner.finish(game.0[0], true);
    runner.update(0.0, &mut game);
    assert_eq!(runner.held(), Some(b), "the next start");

    runner.resume();
    runner.update(0.0, &mut game);
    assert_eq!((runner.held(), game.0.len()), (None, 2));
}
