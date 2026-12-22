//! The example behavior is sound, and its task graphs compile with the
//! Blueprint plugin's compiler as saving and packaging compile them.

use std::path::Path;

use blueprint_editor_plugin as _;
use npcs_editor::behavior::graphs;
use npcs_plugin::npcs_component::npcs_behavior::document::Behavior;
use npcs_plugin::npcs_component::npcs_behavior::tree;
use plugin_editor_api::CookOptimization;
use plugin_editor_api::file_types::CookContext;

#[test]
fn the_example_runs_and_packages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = root.join("guard.behavior");
    let mut behavior = Behavior::load(include_str!("../guard.behavior")).unwrap();
    let (tree, problems) = tree::build("guard.behavior", &behavior, &|_| None);
    assert!(tree.is_some() && problems.is_empty(), "{problems:?}");
    assert_eq!(graphs::check("guard.behavior", &behavior), []);

    let cooked = graphs::cook(&CookContext {
        project_root: root,
        source_path: &file,
        content_path: Path::new("assets/guard.behavior"),
        optimization: CookOptimization::default(),
    })
    .unwrap();
    let files: Vec<_> = cooked
        .files
        .iter()
        .map(|file| file.path.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(
        files,
        [
            "assets/guard.behavior",
            "assets/guard.behavior.graphs/t1.pvm"
        ]
    );

    // What is wrong is said of the task and the node it is in.
    behavior.tasks[0].graph["nodes"]["wait"]["node_type"] = "no_such_node".into();
    let problems = graphs::check("guard.behavior", &behavior);
    assert_eq!(
        problems
            .first()
            .map(|problem| (problem.task.as_str(), problem.node.as_deref())),
        Some(("t1", Some("wait"))),
        "{problems:?}"
    );
}
