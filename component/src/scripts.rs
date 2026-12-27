//! The compiled graphs of behaviors: where they are, and running one.
//!
//! A task graph is a script module of its own. A game carries it compiled,
//! beside the behavior (`<behavior file>.graphs/<task id>.pvm`); the editor compiles it
//! where the behavior is read ([`GraphCompiler`]), so nothing is left on disk
//! to go stale.

use std::path::{Path, PathBuf};

use npcs_behavior::document::TaskGraph;

use engine_backend::scene::game_hooks::ScriptHost;
use npcs_behavior::names::{
    FINISHED_VARIABLE, NPC_VARIABLE, STOPPED_FUNCTION, SUCCEEDED_VARIABLE, param_variable,
};
use npcs_behavior::runner::Given;
use npcs_behavior::tree::{GraphRef, Test, Tree, Value, What};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_script_vm::{Object, Value as ScriptValue};

/// A compiled graph, read.
pub struct Module {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

pub fn class_name(graph: &GraphRef) -> String {
    format!("npc:{}:{}", graph.behavior, graph.task)
}

pub fn cooked_path(graph: &GraphRef) -> String {
    format!("{}.graphs/{}.pvm", graph.behavior, graph.task)
}

/// Compiles task graphs, where the plugin is linked with its editor.
pub struct GraphCompiler {
    pub origin: &'static str,
    /// The graph's module, or what is wrong with it. Called on a worker.
    pub compile: fn(&GraphRef, &TaskGraph) -> Result<Vec<u8>, String>,
}

impl pulsar_plugins::Contribution for GraphCompiler {
    const CATEGORY: &'static str = "npcs.graph_compiler";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        "npcs.graph_compiler".to_owned()
    }
}

pulsar_plugins::registration!(GraphCompiler);

/// Every graph a tree runs.
pub fn graphs(tree: &Tree) -> Vec<&GraphRef> {
    let mut graphs: Vec<&GraphRef> = Vec::new();
    for card in &tree.cards {
        if let What::Graph(graph) = &card.what {
            graphs.push(graph);
        }
        graphs.extend(card.meanwhile.iter().map(|(graph, ..)| graph));
        // The methods of a Task Network are no cards of the tree.
        if let What::Network { spec, .. } = &card.what {
            let methods = spec.methods.iter();
            graphs.extend(methods.flat_map(|method| method.graphs.iter().map(|(graph, _)| graph)));
        }
        graphs.extend(card.tests.iter().filter_map(|(test, _)| {
            if let Test::Graph { graph, .. } = test {
                Some(graph)
            } else {
                None
            }
        }));
    }
    graphs.sort_by(|a, b| (&a.behavior, &a.task).cmp(&(&b.behavior, &b.task)));
    graphs.dedup();
    graphs
}

/// A graph's module: as the game carries it, or compiled from `task`.
pub fn module(
    project: &Path,
    graph: &GraphRef,
    task: Option<&TaskGraph>,
) -> Result<Module, String> {
    let path = project.join(cooked_path(graph));
    if let Ok(bytes) = engine_fs::virtual_fs::read_file(&path) {
        return Ok(Module { path, bytes });
    }
    let compiler = pulsar_plugins::registered::<GraphCompiler>()
        .next()
        .ok_or("it is not in the package")?;
    let bytes = (compiler.compile)(graph, task.ok_or("it is gone")?)?;
    Ok(Module { path, bytes })
}

fn script_value(value: &Value) -> Option<ScriptValue> {
    Some(match value {
        Value::None => return None,
        Value::Number(number) => ScriptValue::Float(*number),
        Value::Integer(number) => ScriptValue::Int(*number),
        Value::YesNo(yes) => ScriptValue::Bool(*yes),
        Value::Text(text) => ScriptValue::Str(text.as_str().into()),
        Value::Object(object) => ScriptValue::Entity(Entity::from_bits(*object)),
        Value::Position(at) => {
            ScriptValue::Object(Object::new("Vec3", glam::DVec3::from_array(*at).as_vec3()))
        }
    })
}

/// A graph's variables: its NPC, and what its card gives it. What is not set
/// keeps the parameter's default.
pub fn variables(npc: Entity, given: &Given) -> Vec<(String, ScriptValue)> {
    let mut variables = vec![(NPC_VARIABLE.to_owned(), ScriptValue::Entity(npc))];
    variables.extend(
        given
            .iter()
            .filter_map(|(id, value)| Some((param_variable(id), script_value(value)?))),
    );
    variables
}

/// How a graph ended, once it has.
pub fn outcome(scripts: &dyn ScriptHost, id: &str) -> Option<bool> {
    if scripts.has_failed(id) {
        return Some(false);
    }
    let is = |variable| matches!(scripts.read(id, variable), Some(ScriptValue::Bool(true)));
    is(FINISHED_VARIABLE).then(|| is(SUCCEEDED_VARIABLE))
}

/// Another branch took over: let the graph put things back.
pub fn stop(scripts: &mut dyn ScriptHost, world: &mut World, id: &str) {
    scripts.call(world, id, STOPPED_FUNCTION);
    scripts.end(world, id);
}

/// Run a condition graph, which answers at once.
pub fn ask(
    scripts: &mut dyn ScriptHost,
    world: &mut World,
    npc: Entity,
    graph: &GraphRef,
    variables: &[(String, ScriptValue)],
) -> bool {
    let id = format!("npc:{}:condition", npc.bits());
    if let Err(why) = scripts.start(world, &id, &class_name(graph), npc, variables) {
        tracing::debug!("a condition could not be asked: {why}");
        return false;
    }
    let answer = outcome(scripts, &id);
    scripts.end(world, &id);
    if answer.is_none() {
        tracing::warn!(
            "the condition {} waits; a condition has to answer at once",
            class_name(graph)
        );
    }
    answer.unwrap_or(false)
}
