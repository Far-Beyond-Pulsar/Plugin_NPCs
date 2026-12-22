//! A task's graph as the Blueprint compiler takes it.
//!
//! Two nodes exist only in these graphs. [`INPUT_NODE`] starts the graph and
//! carries the parameters; [`FINISH_NODE`] ends the task. The compiler knows
//! neither, so [`lower`] rewrites them into what it does know: the input
//! node into two event handlers and a variable read for each parameter, the
//! finish node into two variable writes. Every other node passes through
//! with its id, so breakpoints and errors still name the author's nodes.

use std::collections::HashMap;

use graphy::{
    Connection, ConnectionType, DataType, GraphDescription, NodeInstance, Pin, PinInstance, PinType,
};
use serde_json::{Value, json};

use crate::document::{TaskGraph, ValueType};

pub use crate::names::*;

/// A variable of the lowered graph.
#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub id: String,
    pub name: String,
    pub type_name: &'static str,
    pub default: Option<Value>,
}

#[derive(Debug)]
pub struct Lowered {
    pub graph: GraphDescription,
    pub variables: Vec<Variable>,
}

/// Something the author has to fix, at a node where there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub node: Option<String>,
    pub message: String,
}

fn problem(node: Option<&str>, message: impl Into<String>) -> Problem {
    Problem {
        node: node.map(str::to_owned),
        message: message.into(),
    }
}

pub fn type_name(value_type: ValueType) -> &'static str {
    match value_type {
        ValueType::Number => "f64",
        ValueType::Integer => "i64",
        ValueType::YesNo => "bool",
        ValueType::Text => "String",
        ValueType::Object => "Entity",
        ValueType::Position => "Vec3",
    }
}

fn pin(id: &str, data_type: DataType, pin_type: PinType) -> PinInstance {
    PinInstance {
        id: id.into(),
        pin: Pin {
            id: id.into(),
            name: id.into(),
            data_type,
            pin_type,
        },
    }
}

fn node_like(source: &NodeInstance, id: String, node_type: String) -> NodeInstance {
    NodeInstance {
        id,
        node_type,
        inputs: Vec::new(),
        outputs: Vec::new(),
        properties: HashMap::new(),
        typed_properties: HashMap::new(),
        ..source.clone()
    }
}

fn setter(source: &NodeInstance, id: String, variable: &str) -> NodeInstance {
    let mut node = node_like(source, id, format!("set_{variable}"));
    node.inputs = vec![
        pin("exec", DataType::Exec, PinType::Input),
        pin("value", DataType::typed("bool"), PinType::Input),
    ];
    node.outputs = vec![pin("exec_out", DataType::Exec, PinType::Output)];
    node
}

/// `task`'s graph without the nodes only task graphs have.
pub fn lower(task: &TaskGraph) -> Result<Lowered, Vec<Problem>> {
    let mut graph: GraphDescription =
        serde_json::from_value(task.graph.clone()).map_err(|error| {
            vec![problem(
                None,
                format!("`{}` cannot be read: {error}", task.name),
            )]
        })?;
    let mut problems = Vec::new();

    let mut inputs: Vec<String> = graph
        .nodes
        .values()
        .filter(|n| n.node_type == INPUT_NODE)
        .map(|n| n.id.clone())
        .collect();
    inputs.sort();
    if inputs.is_empty() {
        problems.push(problem(None, format!("`{}` has no Task Input", task.name)));
    }
    for extra in inputs.iter().skip(1) {
        problems.push(problem(Some(extra), "a task has one Task Input"));
    }
    let finishes: Vec<String> = graph
        .nodes
        .values()
        .filter(|n| n.node_type == FINISH_NODE)
        .map(|n| n.id.clone())
        .collect();
    if finishes.is_empty() {
        problems.push(problem(
            None,
            format!(
                "`{}` never reaches Finish Task, so it would never end",
                task.name
            ),
        ));
    }
    if !problems.is_empty() {
        return Err(problems);
    }

    let mut variables = vec![
        Variable {
            id: FINISHED_VARIABLE.into(),
            name: FINISHED_VARIABLE.into(),
            type_name: "bool",
            default: Some(json!(false)),
        },
        Variable {
            id: SUCCEEDED_VARIABLE.into(),
            name: SUCCEEDED_VARIABLE.into(),
            type_name: "bool",
            default: Some(json!(false)),
        },
    ];
    variables.push(Variable {
        id: NPC_VARIABLE.into(),
        name: NPC_VARIABLE.into(),
        type_name: "Entity",
        default: None,
    });
    for param in &task.params {
        let name = param_variable(&param.id);
        variables.push(Variable {
            id: name.clone(),
            name,
            type_name: type_name(param.value_type),
            default: param.default.clone(),
        });
    }
    for private in &task.variables {
        variables.push(Variable {
            id: private.id.clone(),
            name: private.name.clone(),
            type_name: type_name(private.value_type),
            default: private.default.clone(),
        });
    }

    let input = graph.nodes.remove(&inputs[0]).expect("found above");
    // The start keeps the author's node id: a breakpoint on Task Input stops there.
    let stopped = format!("{}::{STOPPED_PIN}", input.id);
    for (id, node_type) in [
        (input.id.clone(), "begin_play"),
        (stopped.clone(), STOPPED_FUNCTION),
    ] {
        let mut event = node_like(&input, id, node_type.into());
        event.outputs = vec![pin("Body", DataType::Exec, PinType::Output)];
        graph.nodes.insert(event.id.clone(), event);
    }
    let mut readers: HashMap<String, String> = HashMap::new();
    for connection in graph
        .connections
        .iter_mut()
        .filter(|c| c.source_node == input.id)
    {
        match connection.source_pin.as_str() {
            START_PIN => connection.source_pin = "Body".into(),
            STOPPED_PIN => {
                connection.source_node = stopped.clone();
                connection.source_pin = "Body".into();
            }
            other => {
                let (variable, data) = if other == NPC_PIN {
                    (NPC_VARIABLE.to_owned(), "Entity")
                } else if let Some(param) = task.params.iter().find(|p| param_pin(&p.id) == other) {
                    (param_variable(&param.id), type_name(param.value_type))
                } else {
                    problems.push(problem(
                        Some(&connection.target_node),
                        "this is wired to a parameter the task no longer has",
                    ));
                    continue;
                };
                let id = readers.entry(other.to_owned()).or_insert_with(|| {
                    let mut reader = node_like(
                        &input,
                        format!("{}::{other}", input.id),
                        format!("get_{variable}"),
                    );
                    reader.outputs = vec![pin("value", DataType::typed(data), PinType::Output)];
                    let id = reader.id.clone();
                    graph.nodes.insert(id.clone(), reader);
                    id
                });
                connection.source_node = id.clone();
                connection.source_pin = "value".into();
            }
        }
    }

    for id in finishes {
        let finish = graph.nodes.remove(&id).expect("found above");
        // The result first, under the author's id, then the end of the task.
        let mut succeeded = setter(&finish, id.clone(), SUCCEEDED_VARIABLE);
        succeeded.properties.insert(
            "value".into(),
            finish
                .properties
                .get(SUCCEEDED_PIN)
                .cloned()
                .unwrap_or(json!(true)),
        );
        let mut finished = setter(&finish, format!("{id}::finished"), FINISHED_VARIABLE);
        finished.properties.insert("value".into(), json!(true));
        for connection in graph
            .connections
            .iter_mut()
            .filter(|c| c.target_node == id && c.target_pin == SUCCEEDED_PIN)
        {
            connection.target_pin = "value".into();
        }
        graph.connections.push(Connection {
            id: Some(format!("{id}::then")),
            source_node: id.clone(),
            source_pin: "exec_out".into(),
            target_node: finished.id.clone(),
            target_pin: "exec".into(),
            connection_type: ConnectionType::Execution,
        });
        graph.nodes.insert(succeeded.id.clone(), succeeded);
        graph.nodes.insert(finished.id.clone(), finished);
    }

    if problems.is_empty() {
        Ok(Lowered { graph, variables })
    } else {
        Err(problems)
    }
}
