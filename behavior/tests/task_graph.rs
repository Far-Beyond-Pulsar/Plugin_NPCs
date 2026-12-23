//! A task graph of a behavior, lowered, compiled by the Blueprint compiler
//! as it is, and run by the script runtime.

use blueprint_compiler::{ClassSource, VariableSource, compile};
use npcs_behavior::document::{Behavior, TaskGraph};
use npcs_behavior::task_graph::{
    self, FINISHED_VARIABLE, NPC_VARIABLE, STOPPED_FUNCTION, SUCCEEDED_VARIABLE, lower,
    param_variable,
};
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::ScriptRuntime;
use pulsar_script_vm::{Module, NativeRegistry, Value};
use serde_json::{Value as Json, json};

/// Nodes as `(id, type, [(pin, type, is output)], properties)`, through the
/// graph library's own types so the saved form is the real one.
fn graph(
    nodes: &[(&str, &str, &[(&str, &str, bool)], Json)],
    wires: &[(&str, &str, &str, &str)],
) -> Json {
    use graphy::*;
    let mut graph = GraphDescription::new("task");
    for (id, node_type, pins, properties) in nodes {
        let mut node = NodeInstance {
            id: (*id).into(),
            node_type: (*node_type).into(),
            position: Position::new(0.0, 0.0),
            inputs: Vec::new(),
            outputs: Vec::new(),
            properties: properties
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect(),
            typed_properties: Default::default(),
        };
        for (pin, ty, out) in *pins {
            let data_type = if *ty == "exec" {
                DataType::Exec
            } else {
                DataType::typed(*ty)
            };
            let pin_type = if *out {
                PinType::Output
            } else {
                PinType::Input
            };
            let made = PinInstance {
                id: (*pin).into(),
                pin: Pin {
                    id: (*pin).into(),
                    name: (*pin).into(),
                    data_type,
                    pin_type,
                },
            };
            if *out {
                node.outputs.push(made)
            } else {
                node.inputs.push(made)
            }
        }
        graph.nodes.insert(node.id.clone(), node);
    }
    for (from, from_pin, to, to_pin) in wires {
        let exec = graph.nodes[*from]
            .outputs
            .iter()
            .any(|p| p.id == *from_pin && p.pin.data_type == DataType::Exec);
        graph.connections.push(Connection {
            id: Some(format!("{from}-{to}-{to_pin}")),
            source_node: (*from).into(),
            source_pin: (*from_pin).into(),
            target_node: (*to).into(),
            target_pin: (*to_pin).into(),
            connection_type: if exec {
                ConnectionType::Execution
            } else {
                ConnectionType::Data
            },
        });
    }
    serde_json::to_value(graph).unwrap()
}

/// Keep Damage in `dealt`, wait half a second, finish; when stopped, note it.
fn swing(damage_pin: &str) -> TaskGraph {
    let set = |ty| {
        [
            ("exec", "exec", false),
            ("value", ty, false),
            ("exec_out", "exec", true),
        ]
    };
    let (float, entity, boolean) = (set("f64"), set("Entity"), set("bool"));
    let graph = graph(
        &[
            (
                "in",
                task_graph::INPUT_NODE,
                &[
                    (task_graph::START_PIN, "exec", true),
                    (task_graph::STOPPED_PIN, "exec", true),
                    (task_graph::NPC_PIN, "Entity", true),
                    (damage_pin, "f64", true),
                ],
                json!({}),
            ),
            ("deal", "set_dealt", &float, json!({})),
            ("who", "set_who", &entity, json!({})),
            (
                "wait",
                "delay",
                &[
                    ("exec", "exec", false),
                    ("milliseconds", "i64", false),
                    ("Completed", "exec", true),
                ],
                json!({ "milliseconds": 500 }),
            ),
            (
                "end",
                task_graph::FINISH_NODE,
                &[
                    ("exec", "exec", false),
                    (task_graph::SUCCEEDED_PIN, "bool", false),
                ],
                json!({ "succeeded": true }),
            ),
            ("tidy", "set_tidied", &boolean, json!({ "value": true })),
        ],
        &[
            ("in", task_graph::START_PIN, "deal", "exec"),
            ("in", damage_pin, "deal", "value"),
            ("deal", "exec_out", "who", "exec"),
            ("in", task_graph::NPC_PIN, "who", "value"),
            ("who", "exec_out", "wait", "exec"),
            ("wait", "Completed", "end", "exec"),
            ("in", task_graph::STOPPED_PIN, "tidy", "exec"),
        ],
    );
    let behavior = json!({
        "version": 1, "id": "b", "nodes": {},
        "tasks": [{
            "id": "t1", "name": "Swing Baton", "graph": graph,
            "params": [{ "id": "p2", "name": "Damage", "type": "number", "default": 10.0 }],
            "variables": [
                { "id": "v1", "name": "dealt", "type": "number" },
                { "id": "v2", "name": "who", "type": "object" },
                { "id": "v3", "name": "tidied", "type": "yes_no" }
            ]
        }]
    });
    let loaded = Behavior::load(&behavior.to_string()).unwrap();
    Behavior::load(&loaded.save()).unwrap().tasks.remove(0)
}

fn module(task: &TaskGraph) -> Module {
    let lowered = lower(task).unwrap();
    let variables: Vec<VariableSource> = lowered
        .variables
        .iter()
        .map(|v| VariableSource {
            id: Some(v.id.clone()),
            name: v.name.clone(),
            type_name: v.type_name.into(),
            default: v.default.clone(),
            ..VariableSource::default()
        })
        .collect();
    compile(
        &ClassSource {
            name: "b.t1",
            graph: &lowered.graph,
            variables: &variables,
            events: &[],
            known_events: &[],
            version: 0,
        },
        &NativeRegistry::with_engine_natives(),
    )
    .unwrap()
}

fn start(rt: &mut ScriptRuntime, id: &str, npc: Entity, damage: f64) {
    let given = [
        (param_variable("p2"), Value::Float(damage)),
        (NPC_VARIABLE.into(), Value::Entity(npc)),
    ];
    rt.spawn(id, "b.t1", Some(npc), &given).unwrap();
}

fn runtime() -> (ScriptRuntime, World, Entity) {
    let folder = std::env::temp_dir().join(format!("npcs_task_graph_{}", std::process::id()));
    let mut rt = ScriptRuntime::new(folder);
    rt.load_class(module(&swing("param_p2"))).unwrap();
    // The NPC's own Blueprint, on the same object.
    rt.load_class(Module::new("Guard")).unwrap();
    let mut world = World::new();
    let npc = world.spawn();
    rt.spawn("guard", "Guard", Some(npc), &[]).unwrap();
    (rt, world, npc)
}

fn flag(rt: &ScriptRuntime, id: &str, name: &str) -> bool {
    rt.variable(id, name) == Some(&Value::Bool(true))
}

#[test]
fn a_task_runs_beside_the_npcs_own_script_until_it_finishes() {
    let (mut rt, mut world, npc) = runtime();
    start(&mut rt, "run-1", npc, 15.0);
    assert!(rt.dispatch_pending_begin_play(&mut world).is_empty());
    assert_eq!(rt.variable("run-1", "dealt"), Some(&Value::Float(15.0)));
    assert_eq!(rt.variable("run-1", "who"), Some(&Value::Entity(npc)));
    assert_eq!(rt.entity_of("guard"), rt.entity_of("run-1"));

    assert!(rt.tick_all(&mut world, 0.3).is_empty());
    assert!(!flag(&rt, "run-1", FINISHED_VARIABLE), "still waiting");
    assert!(rt.tick_all(&mut world, 0.3).is_empty());
    assert!(flag(&rt, "run-1", FINISHED_VARIABLE) && flag(&rt, "run-1", SUCCEEDED_VARIABLE));

    rt.despawn("run-1", &mut world).unwrap();
    assert_eq!(rt.class_of("guard"), Some("Guard"));
}

#[test]
fn a_stopped_task_puts_things_back_and_the_next_run_is_fresh() {
    let (mut rt, mut world, npc) = runtime();
    start(&mut rt, "run-1", npc, 15.0);
    rt.dispatch_pending_begin_play(&mut world);
    rt.send_event("run-1", STOPPED_FUNCTION, &[], &mut world)
        .unwrap();
    assert!(flag(&rt, "run-1", "tidied"));
    rt.despawn("run-1", &mut world).unwrap();

    start(&mut rt, "run-2", npc, 20.0);
    rt.dispatch_pending_begin_play(&mut world);
    assert!(!flag(&rt, "run-2", "tidied") && !flag(&rt, "run-2", FINISHED_VARIABLE));
    assert_eq!(rt.variable("run-2", "dealt"), Some(&Value::Float(20.0)));
    // The first run's wait went with it.
    assert!(rt.tick_all(&mut world, 0.4).is_empty());
    assert!(!flag(&rt, "run-2", FINISHED_VARIABLE));
}

#[test]
fn a_wire_to_a_deleted_parameter_is_reported_at_its_node() {
    let problems = lower(&swing("param_gone")).unwrap_err();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].node.as_deref(), Some("deal"));
}

#[test]
fn breakpoints_name_the_authors_nodes() {
    let (mut rt, mut world, npc) = runtime();
    start(&mut rt, "run-1", npc, 15.0);
    let stops = rt
        .set_node_breakpoint(
            "run-1",
            "begin_play",
            blueprint_compiler::GRAPH_FILE,
            "deal",
        )
        .unwrap();
    assert!(stops > 0);
    rt.dispatch_pending_begin_play(&mut world);
    assert_eq!(rt.take_debug_events().len(), 1);
}
