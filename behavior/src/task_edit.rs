//! Changing a task's graph, for its editor.

use graphy::{
    Connection, ConnectionType, DataType, GraphDescription, NodeInstance, Pin, PinInstance,
    PinType, Position,
};
use serde_json::{Map, Value, json};

use crate::document::{GraphKind, TaskGraph};
use crate::names::{
    FINISH_NODE, INPUT_NODE, NPC_PIN, START_PIN, STOPPED_PIN, SUCCEEDED_PIN, param_pin,
};
use crate::task_graph::type_name;

/// A pin whose label is not its id.
fn named(id: &str, name: &str, data_type: DataType, pin_type: PinType) -> PinInstance {
    PinInstance::new(id, Pin::new(id, name, data_type, pin_type))
}

/// The outputs of `task`'s input node.
fn outputs(task: &TaskGraph) -> Vec<PinInstance> {
    let mut pins = vec![named(START_PIN, "Start", DataType::Exec, PinType::Output)];
    // A condition answers at once, so nothing can cut it short.
    if task.kind == GraphKind::Task {
        pins.push(named(
            STOPPED_PIN,
            "Stopped Early",
            DataType::Exec,
            PinType::Output,
        ));
    }
    pins.push(named(
        NPC_PIN,
        "NPC",
        DataType::typed("Entity"),
        PinType::Output,
    ));
    pins.extend(task.params.iter().map(|param| {
        named(
            &param_pin(&param.id),
            &param.name,
            DataType::typed(type_name(param.value_type)),
            PinType::Output,
        )
    }));
    pins
}

pub fn input_node(task: &TaskGraph, id: &str, at: Position) -> NodeInstance {
    let mut node = NodeInstance::new(id, INPUT_NODE, at);
    node.outputs = outputs(task);
    node
}

pub fn finish_node(kind: GraphKind, id: &str, at: Position) -> NodeInstance {
    let mut node = NodeInstance::new(id, FINISH_NODE, at);
    let label = if kind == GraphKind::Task {
        "Succeeded"
    } else {
        "Yes"
    };
    node.inputs = vec![
        named("exec", "", DataType::Exec, PinType::Input),
        named(
            SUCCEEDED_PIN,
            label,
            DataType::typed("bool"),
            PinType::Input,
        ),
    ];
    node.set_property(SUCCEEDED_PIN, json!(true));
    node
}

/// A node that reads or writes a variable of the task.
pub fn variable_node(
    task: &TaskGraph,
    node_type: &str,
    id: &str,
    at: Position,
) -> Option<NodeInstance> {
    let (name, writes) = match (
        node_type.strip_prefix("get_"),
        node_type.strip_prefix("set_"),
    ) {
        (Some(name), _) => (name, false),
        (_, Some(name)) => (name, true),
        _ => return None,
    };
    let variable = task
        .variables
        .iter()
        .find(|variable| variable.name == name)?;
    let held = DataType::typed(type_name(variable.value_type));
    let mut node = NodeInstance::new(id, node_type, at);
    if writes {
        node.inputs = vec![
            named("exec", "", DataType::Exec, PinType::Input),
            named("value", name, held, PinType::Input),
        ];
        node.outputs = vec![named("exec_out", "", DataType::Exec, PinType::Output)];
    } else {
        node.outputs = vec![named("value", name, held, PinType::Output)];
    }
    Some(node)
}

/// A graph that ends as soon as it starts, for a new task.
pub fn blank(task: &TaskGraph) -> GraphDescription {
    let mut graph = GraphDescription::new(&task.name);
    let (input, finish) = (
        input_node(task, "input", Position::new(0.0, 0.0)),
        finish_node(task.kind, "finish", Position::new(420.0, 0.0)),
    );
    graph.connections.push(Connection::new(
        "input",
        START_PIN,
        "finish",
        "exec",
        ConnectionType::Execution,
    ));
    graph.nodes.insert(input.id.clone(), input);
    graph.nodes.insert(finish.id.clone(), finish);
    graph
}

/// The graph in `task`; a new one when it has none.
pub fn open(task: &TaskGraph) -> Result<GraphDescription, String> {
    if task.graph.is_null() {
        return Ok(blank(task));
    }
    let mut graph: GraphDescription =
        serde_json::from_value(task.graph.clone()).map_err(|error| error.to_string())?;
    follow(&mut graph, task);
    Ok(graph)
}

/// Make the pins of `graph` those of the parameters and variables `task`
/// has. Wires on what is gone, or holds something else now, go with it.
pub fn follow(graph: &mut GraphDescription, task: &TaskGraph) {
    let mut pins = Vec::new();
    for node in graph.nodes.values_mut() {
        let new = match node.node_type.as_str() {
            INPUT_NODE => Some(input_node(task, &node.id, node.position)),
            kind => variable_node(task, kind, &node.id, node.position),
        };
        let Some(new) = new else { continue };
        let stays = |old: &PinInstance| {
            let same = new
                .inputs
                .iter()
                .chain(&new.outputs)
                .find(|new| new.id == old.id);
            same.is_some_and(|same| same.data_type() == old.data_type())
        };
        pins.extend(
            node.inputs
                .iter()
                .chain(&node.outputs)
                .filter(|old| !stays(old))
                .map(|old| (node.id.clone(), old.id.clone())),
        );
        (node.inputs, node.outputs) = (new.inputs, new.outputs);
    }
    let gone = |node: &str, pin: &str| pins.iter().any(|(of, id)| of == node && id == pin);
    graph.connections.retain(|wire| {
        !gone(&wire.source_node, &wire.source_pin) && !gone(&wire.target_node, &wire.target_pin)
    });
}

/// As it is saved: in one order, whatever order the graph holds its nodes in.
pub fn saved(graph: &GraphDescription) -> Value {
    fn sorted(value: Value) -> Value {
        match value {
            Value::Object(fields) => {
                let mut fields: Vec<(String, Value)> = fields
                    .into_iter()
                    .map(|(key, value)| (key, sorted(value)))
                    .collect();
                fields.sort_by(|a, b| a.0.cmp(&b.0));
                Value::Object(Map::from_iter(fields))
            }
            Value::Array(parts) => Value::Array(parts.into_iter().map(sorted).collect()),
            other => other,
        }
    }
    sorted(serde_json::to_value(graph).unwrap_or_default())
}

/// Call variable `id` `to`, in the list and in every node that uses it.
pub fn rename_variable(task: &mut TaskGraph, id: &str, to: &str) {
    let to = to.trim();
    let taken = |name: &str| name.is_empty() || name.starts_with("__npc");
    if taken(to)
        || task
            .variables
            .iter()
            .any(|other| other.id != id && other.name == to)
    {
        return;
    }
    let Some(variable) = task.variables.iter_mut().find(|variable| variable.id == id) else {
        return;
    };
    let from = std::mem::replace(&mut variable.name, to.to_owned());
    if let Some(nodes) = task.graph.get_mut("nodes").and_then(Value::as_object_mut) {
        for node in nodes.values_mut() {
            for does in ["get_", "set_"] {
                if node["node_type"] == json!(format!("{does}{from}")) {
                    node["node_type"] = json!(format!("{does}{to}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Param, ValueType};
    use crate::task_graph::lower;

    fn param(id: &str, name: &str, value_type: ValueType) -> Param {
        Param {
            id: id.into(),
            name: name.into(),
            value_type,
            ..Param::default()
        }
    }

    #[test]
    fn a_new_task_and_a_new_condition_are_whole() {
        for kind in [GraphKind::Task, GraphKind::Condition] {
            let mut task = TaskGraph {
                id: "t1".into(),
                name: "New".into(),
                kind,
                ..TaskGraph::default()
            };
            task.graph = saved(&open(&task).unwrap());
            lower(&task).unwrap();
            assert_eq!(
                saved(&open(&task).unwrap()),
                task.graph,
                "opening it changes nothing"
            );
        }
    }

    #[test]
    fn wires_stay_with_a_parameter_until_it_holds_something_else() {
        let mut task = TaskGraph {
            name: "Swing".into(),
            params: vec![param("p1", "Damage", ValueType::Number)],
            ..TaskGraph::default()
        };
        task.variables = vec![param("v1", "Dealt", ValueType::Number)];
        let mut graph = blank(&task);
        let set = variable_node(&task, "set_Dealt", "set", Position::new(0.0, 0.0)).unwrap();
        graph.nodes.insert("set".into(), set);
        graph.connections.push(Connection::new(
            "input",
            param_pin("p1"),
            "set",
            "value",
            ConnectionType::Data,
        ));
        task.graph = saved(&graph);

        task.params[0].name = "Harm".into();
        rename_variable(&mut task, "v1", "Harm done");
        let graph = open(&task).unwrap();
        assert_eq!(graph.connections.len(), 2);
        assert_eq!(graph.nodes["set"].node_type, "set_Harm done");
        assert_eq!(
            graph.nodes["input"].outputs.last().unwrap().pin.name,
            "Harm"
        );

        task.params[0].value_type = ValueType::Text;
        assert_eq!(open(&task).unwrap().connections.len(), 1);
        task.params.clear();
        assert_eq!(open(&task).unwrap().nodes["input"].outputs.len(), 3);
    }
}
