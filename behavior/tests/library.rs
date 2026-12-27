//! A card runs a graph of another behavior.

use npcs_behavior::document::Behavior;
use npcs_behavior::tree::{self, What};
use serde_json::json;

fn behavior(value: serde_json::Value) -> Behavior {
    Behavior::load(&value.to_string()).unwrap()
}

#[test]
fn a_graph_of_the_library_is_the_one_its_file_has() {
    let library = behavior(json!({
        "version": 1, "tasks": [{ "id": "t1", "name": "Wave" }]
    }));
    let user = behavior(json!({
        "version": 1, "root": "n1",
        "nodes": { "n1": { "kind": "graph", "task": "Lib.behavior#t1" } }
    }));
    let open = |file: &str| (file == "Lib.behavior").then(|| library.clone());
    let (tree, problems) = tree::build("User.behavior", &user, &open);
    assert!(problems.iter().all(|p| p.harmless), "{problems:?}");
    let runs = tree
        .unwrap()
        .cards
        .into_iter()
        .find_map(|card| match card.what {
            What::Graph(graph) => Some((graph.behavior, graph.task)),
            _ => None,
        });
    assert_eq!(runs, Some(("Lib.behavior".into(), "t1".into())));

    let (_, problems) = tree::build("User.behavior", &user, &|_| None);
    let said: Vec<_> = problems.iter().map(|p| p.message.as_str()).collect();
    assert!(said.iter().any(|m| m.contains("Lib.behavior")), "{said:?}");
}
