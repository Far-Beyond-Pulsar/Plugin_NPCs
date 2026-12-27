//! The tests an author saves in a behavior.

use npcs_behavior::cases;
use npcs_behavior::document::Behavior;
use serde_json::json;

fn behavior(expected: &str) -> Behavior {
    serde_json::from_value(json!({
        "version": 1,
        "memory": [{"id": "t", "name": "Target", "type": "object"}],
        "root": "top",
        "nodes": {
            "top": {"kind": "selector", "children": ["chase", "idle"]},
            "chase": {"kind": "send_event", "name": "Chase", "settings": {"name": "chase"},
                      "conditions": [{"value": "t", "is": "set"}]},
            "idle": {"kind": "send_event", "name": "Idle", "settings": {"name": "idle"}}
        },
        "cases": [{"id": "c1", "name": "sees one", "values": {"t": 1}, "cards": [expected]}]
    }))
    .unwrap()
}

#[test]
fn a_case_passes_or_says_what_ran_instead() {
    assert_eq!(cases::run("main", &behavior("chase"), &|_| None), Ok(()));
    let failed = cases::run("main", &behavior("idle"), &|_| None).unwrap_err();
    assert_eq!(
        failed,
        ["test `sees one`: expected Idle to run, and Chase does"]
    );
}

#[test]
fn cases_survive_a_save() {
    let behavior = behavior("chase");
    assert_eq!(Behavior::load(&behavior.save()).unwrap(), behavior);
}
