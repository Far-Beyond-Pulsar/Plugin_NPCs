//! The graph of a task or condition, for an assistant: read it, and change it
//! in steps. It uses what the task canvas uses: the profile's node list and
//! its rules, and the graph's pins following the task.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use graphy::{
    Connection, ConnectionType, DataType, GraphCommand, GraphDescription, NodeInstance, PinRef,
    Position,
};
use graphy_gpui::{GraphProfile, apply_transaction, dynamic_pin_commands};
use npcs_behavior::document::{Behavior, GraphKind, Param, TaskGraph};
use npcs_behavior::{edit, task_edit};
use pulsar_reflection::RUNTIME_TYPE_REGISTRY;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tool_registry_macros::tool;
use ui_common::inspector::normalize_pin_value;

use super::{as_read, check, file, revision_of, writable};
use crate::behavior::{editor, graphs};

/// Steps of one call.
const MOST_STEPS: usize = 100;
/// Node definitions one search answers.
const FOUND: usize = 40;
/// How far right of the others a node is put that names no place.
const APART: f64 = 280.0;

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    AddNode {
        definition: String,
        #[serde(rename = "as", default)]
        name: Option<String>,
        #[serde(default)]
        at: Option<[f64; 2]>,
    },
    SetValue {
        node: String,
        pin: String,
        value: Value,
    },
    Connect {
        from: String,
        from_pin: String,
        to: String,
        to_pin: String,
    },
    Disconnect {
        #[serde(default)]
        from: Option<String>,
        #[serde(default)]
        from_pin: Option<String>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        to_pin: Option<String>,
    },
    RemoveNode {
        node: String,
    },
    RenameVariable {
        variable: String,
        to: String,
    },
}

/// Read the graph of a task or condition of a behavior: its nodes with their
/// pins and values, its wires, what does not compile, and with a search the
/// nodes that can be added. Needs the Blueprints plugin. Refused while the
/// file is open with changes that are not saved.
///
/// # Arguments
/// * `path` - The behavior file in the project, ending in ".behavior".
/// * `task` - The task or condition, by its id or its name.
/// * `search` - Also list the node definitions whose id, title or category
///   holds this text, for behavior_task_edit's add_node. "" lists the first.
#[tool(category = "level_editor", effect = "read_only")]
pub fn behavior_task_read(path: String, task: String, search: Option<String>) -> Result<Value> {
    let (own, full) = file(&path)?;
    refuse_unsaved(&own, &full)?;
    let (_, behavior) = read(&own, &full)?;
    let at = find_task(&behavior, &task)?;
    let task = &behavior.tasks[at];
    let graph = task_edit::open(task).map_err(|why| anyhow!("{own}: {why}"))?;
    let profile = profile(task)?;
    let nodes = sorted(&graph).map(|node| node_json(&profile, node));
    let wires = graph.connections.iter().map(|wire| {
        json!({
            "from": wire.source_node, "from_pin": wire.source_pin,
            "to": wire.target_node, "to_pin": wire.target_pin,
        })
    });
    let mut answer = json!({
        "path": own,
        "task": {
            "id": task.id,
            "name": task.name,
            "kind": kind(task.kind),
            "params": params(&task.params),
            "variables": params(&task.variables),
        },
        "nodes": nodes.collect::<Vec<_>>(),
        "wires": wires.collect::<Vec<_>>(),
        "problems": task_problems(&own, &behavior, &task.id),
    });
    if let Some(search) = search {
        answer["found"] = found(&profile, &search);
    }
    Ok(answer)
}

/// Change the graph of a task or condition, all steps or none. The pins first
/// follow the task's parameters and variables, so a call with no steps only
/// brings them up to date. If the file is open in the behavior editor this is
/// one step of its undo history; a closed file is written, which cannot be
/// undone. Refused, with nothing changed, if the result does not compile, if
/// the open file has changes that are not saved, or for a behavior that comes
/// with the plugin (copy it into the project).
///
/// # Arguments
/// * `path` - The behavior file in the project, ending in ".behavior".
/// * `task` - The task or condition, by its id or its name.
/// * `steps` - At most 100, done in order. Each is one of:
///   {"do":"add_node","definition":<id from behavior_task_read's search>,"as"?:<name for later steps>,"at"?:[x,y]},
///   {"do":"set_value","node","pin","value": value or null to clear},
///   {"do":"connect","from","from_pin","to","to_pin"} (takes the place of wires in the way),
///   {"do":"disconnect", "from" with "from_pin", and/or "to" with "to_pin"},
///   {"do":"remove_node","node"},
///   {"do":"rename_variable","variable":<id or name>,"to":<new name>}.
#[tool(category = "level_editor", effect = "destructive")]
pub fn behavior_task_edit(path: String, task: String, steps: Vec<Value>) -> Result<Value> {
    if steps.len() > MOST_STEPS {
        bail!("A call takes at most {MOST_STEPS} steps; nothing was changed");
    }
    let (own, full) = file(&path)?;
    writable(&own)?;
    refuse_unsaved(&own, &full)?;
    let (revision, mut behavior) = read(&own, &full)?;
    let at = find_task(&behavior, &task)?;
    let mut work = Work::open(&behavior.tasks[at])?;
    let mut added = BTreeMap::new();
    for (n, step) in steps.into_iter().enumerate() {
        let step: Step = serde_json::from_value(step)
            .map_err(|why| anyhow!("Step {n}: {why}; nothing was changed"))?;
        work.apply(step, &mut added)
            .map_err(|why| anyhow!("Step {n}: {why}; nothing was changed"))?;
    }
    work.task.graph = task_edit::saved(&work.graph);
    let id = work.task.id.clone();
    let shown: Vec<Value> = added
        .values()
        .filter_map(|node| work.graph.nodes.get(node))
        .map(|node| node_json(&work.profile, node))
        .collect();
    behavior.tasks[at] = work.task;

    let broken = task_problems(&own, &behavior, &id);
    if !broken.is_empty() {
        bail!(
            "The graph would not compile, so nothing was changed: {}",
            Value::Array(broken)
        );
    }
    let (problems, runs) = check(&own, &behavior);
    let written = revision_of(&behavior.save());
    write(&full, revision, behavior).map_err(|why| anyhow!("{own}: {why}"))?;
    Ok(json!({
        "written": true,
        "path": own,
        "revision": written,
        "added": added,
        "nodes": shown,
        "runs": runs,
        "problems": problems,
    }))
}

/// Refuse a file that is open with work that is not saved: a tool would read
/// past it, or write over it.
fn refuse_unsaved(own: &str, full: &Path) -> Result<()> {
    if !editor::is_open(full) {
        return Ok(());
    }
    let full = full.to_owned();
    let dirty = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
        editor::unsaved(&full, cx)
    })
    .map_err(|why| anyhow!("{own}: {why}"))?;
    if dirty {
        bail!(
            "{own} is open with changes that are not saved; nothing was done. \
             Ask the person to save it, or to close the tab and discard them"
        );
    }
    Ok(())
}

/// The behavior in `full` and the revision of the text it was read from.
fn read(own: &str, full: &Path) -> Result<(String, Behavior)> {
    let text =
        engine_fs::virtual_fs::read_to_string(full).map_err(|why| anyhow!("{own}: {why}"))?;
    let behavior = Behavior::load(&text).map_err(|why| anyhow!("{own}: {why}"))?;
    Ok((revision_of(&text), behavior))
}

/// Put `behavior` in place of the file that had `revision`. An open tab takes
/// it as one step, also one that had not read the file's last text.
fn write(full: &Path, revision: String, behavior: Behavior) -> Result<(), String> {
    if editor::is_open(full) {
        let full = full.to_owned();
        ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
            as_read(&full, Some(&revision))?;
            editor::replace(&full, behavior, cx)
        })
        .and_then(|done| done)
    } else {
        as_read(full, Some(&revision))?;
        engine_fs::virtual_fs::save_file(full, behavior.save().as_bytes())
            .map_err(|why| why.to_string())
    }
}

fn find_task(behavior: &Behavior, task: &str) -> Result<usize> {
    let tasks = &behavior.tasks;
    if let Some(at) = tasks.iter().position(|it| it.id == task) {
        return Ok(at);
    }
    let named: Vec<usize> = (0..tasks.len())
        .filter(|&n| tasks[n].name == task)
        .collect();
    match named[..] {
        [at] => Ok(at),
        _ => {
            let all: Vec<_> = tasks
                .iter()
                .map(|it| format!("{} ({})", it.name, it.id))
                .collect();
            let many = if named.is_empty() {
                "No"
            } else {
                "More than one"
            };
            bail!(
                "{many} task or condition '{task}'. The behavior has: {}",
                all.join(", ")
            )
        }
    }
}

fn profile(task: &TaskGraph) -> Result<Arc<graphs::TaskProfile>> {
    graphs::profile(Arc::new(RwLock::new((task.clone(), 0))))
        .ok_or_else(|| anyhow!("The Blueprints plugin is not enabled; task graphs need it"))
}

/// What does not compile in the graph of the task `id`.
fn task_problems(own: &str, behavior: &Behavior, id: &str) -> Vec<Value> {
    graphs::check(own, behavior)
        .into_iter()
        .filter(|problem| problem.task == id)
        .map(|problem| json!({ "node": problem.node, "problem": problem.message }))
        .collect()
}

fn kind(kind: GraphKind) -> &'static str {
    match kind {
        GraphKind::Task => "task",
        GraphKind::Condition => "condition",
    }
}

fn params(params: &[Param]) -> Vec<Value> {
    params
        .iter()
        .map(|param| {
            json!({
                "id": param.id,
                "name": param.name,
                "type": npcs_behavior::task_graph::type_name(param.value_type),
                "default": param.default,
            })
        })
        .collect()
}

fn type_said(data_type: &DataType) -> String {
    match data_type {
        DataType::Exec => "exec".to_owned(),
        DataType::Data(data) => data.type_string.clone(),
    }
}

/// The nodes of `graph` in the order of their ids.
fn sorted(graph: &GraphDescription) -> impl Iterator<Item = &NodeInstance> {
    let mut nodes: Vec<&NodeInstance> = graph.nodes.values().collect();
    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    nodes.into_iter()
}

fn node_json(profile: &graphs::TaskProfile, node: &NodeInstance) -> Value {
    let list = |pins: &[graphy::PinInstance]| {
        pins.iter()
            .map(|pin| {
                let mut shown = Map::new();
                shown.insert("pin".into(), json!(pin.id));
                shown.insert("type".into(), json!(type_said(pin.data_type())));
                if !pin.pin.name.is_empty() && pin.pin.name != pin.id {
                    shown.insert("name".into(), json!(pin.pin.name));
                }
                if let Some(value) = node.properties.get(&pin.id) {
                    shown.insert("value".into(), json!(value));
                }
                Value::Object(shown)
            })
            .collect::<Vec<_>>()
    };
    json!({
        "id": node.id,
        "definition": node.node_type,
        "title": profile.presenter().node(node).title,
        "at": [node.position.x, node.position.y],
        "inputs": list(&node.inputs),
        "outputs": list(&node.outputs),
    })
}

/// The definitions of the node picker that hold `search`.
fn found(profile: &graphs::TaskProfile, search: &str) -> Value {
    let search = search.to_lowercase();
    let all: Vec<_> = profile
        .catalog()
        .into_iter()
        .filter(|entry| {
            [&entry.definition, &entry.title, &entry.category]
                .iter()
                .any(|text| text.to_lowercase().contains(&search))
        })
        .collect();
    let shown = all.iter().take(FOUND).map(|entry| {
        json!({
            "definition": entry.definition,
            "title": entry.title,
            "category": entry.category,
            "description": entry.description,
        })
    });
    let mut answer = json!({ "matches": all.len(), "nodes": shown.collect::<Vec<_>>() });
    if all.len() > FOUND {
        answer["more"] = json!("Only the first are listed; search for more of the name.");
    }
    answer
}

/// One task graph being changed.
struct Work {
    task: TaskGraph,
    graph: GraphDescription,
    profile: Arc<graphs::TaskProfile>,
}

impl Work {
    fn open(task: &TaskGraph) -> Result<Self> {
        Ok(Self {
            task: task.clone(),
            graph: task_edit::open(task).map_err(|why| anyhow!("{}: {why}", task.name))?,
            profile: profile(task)?,
        })
    }

    /// `node`, or the node a step of this call added under that name.
    fn node(&self, added: &BTreeMap<String, String>, node: &str) -> Result<String> {
        let id = added.get(node).map_or(node, String::as_str);
        if self.graph.nodes.contains_key(id) {
            Ok(id.to_owned())
        } else {
            bail!("no node '{node}'")
        }
    }

    fn run(&mut self, commands: &[GraphCommand]) -> Result<()> {
        apply_transaction(&mut self.graph, commands).map_err(|why| anyhow!("{why}"))?;
        Ok(())
    }

    /// Bring the pins of `node` in line with what it holds and is wired to.
    fn refresh(&mut self, node: &str) -> Result<()> {
        let commands = dynamic_pin_commands(&*self.profile, &self.graph, node);
        self.run(&commands)
    }

    fn apply(&mut self, step: Step, added: &mut BTreeMap<String, String>) -> Result<()> {
        match step {
            Step::AddNode {
                definition,
                name,
                at,
            } => self.add(&definition, name, at, added),
            Step::SetValue { node, pin, value } => {
                let node = self.node(added, &node)?;
                self.set(&node, &pin, value)
            }
            Step::Connect {
                from,
                from_pin,
                to,
                to_pin,
            } => {
                let from = PinRef {
                    node: self.node(added, &from)?,
                    pin: from_pin,
                };
                let to = PinRef {
                    node: self.node(added, &to)?,
                    pin: to_pin,
                };
                self.connect(&from, &to)
            }
            Step::Disconnect {
                from,
                from_pin,
                to,
                to_pin,
            } => {
                let end = |node: Option<String>, pin: Option<String>| match (node, pin) {
                    (Some(node), Some(pin)) => Ok(Some((self.node(added, &node)?, pin))),
                    (None, None) => Ok(None),
                    _ => Err(anyhow!("an end is a node and its pin")),
                };
                let (from, to) = (end(from, from_pin)?, end(to, to_pin)?);
                if from.is_none() && to.is_none() {
                    bail!("name an end: from with from_pin, or to with to_pin");
                }
                let is = |end: &Option<(String, String)>, node: &str, pin: &str| {
                    end.as_ref().is_none_or(|(of, id)| of == node && id == pin)
                };
                let cut: Vec<_> = self
                    .graph
                    .connections
                    .iter()
                    .filter(|wire| {
                        is(&from, &wire.source_node, &wire.source_pin)
                            && is(&to, &wire.target_node, &wire.target_pin)
                    })
                    .cloned()
                    .collect();
                if cut.is_empty() {
                    bail!("no such wire");
                }
                let touched: Vec<String> = cut
                    .iter()
                    .flat_map(|wire| [wire.source_node.clone(), wire.target_node.clone()])
                    .collect();
                let commands: Vec<_> = cut.into_iter().map(GraphCommand::Disconnect).collect();
                self.run(&commands)?;
                touched.iter().try_for_each(|node| self.refresh(node))
            }
            Step::RemoveNode { node } => {
                let node = self.node(added, &node)?;
                if !self.profile.is_deletable(&self.graph.nodes[&node]) {
                    bail!("'{node}' cannot be removed");
                }
                added.retain(|_, id| *id != node);
                self.run(&[GraphCommand::RemoveNode { id: node }])
            }
            Step::RenameVariable { variable, to } => self.rename(&variable, &to),
        }
    }

    fn add(
        &mut self,
        definition: &str,
        name: Option<String>,
        at: Option<[f64; 2]>,
        added: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let listed = self
            .profile
            .catalog()
            .iter()
            .any(|entry| entry.definition == definition);
        if !listed {
            bail!("no node '{definition}'; find one with behavior_task_read's search");
        }
        // Not a name an earlier step gave, which this node would then go by.
        let id = edit::fresh_id("n", |id| {
            self.graph.nodes.contains_key(id) || added.contains_key(id)
        });
        let name = name.unwrap_or_else(|| id.clone());
        if added.contains_key(&name) || self.graph.nodes.contains_key(&name) && name != id {
            bail!("'{name}' already names a node");
        }
        let at = at.map_or_else(
            || {
                let right = self.graph.nodes.values().map(|node| node.position.x);
                let x = right.fold(f64::NEG_INFINITY, f64::max);
                Position::new(if x.is_finite() { x + APART } else { 0.0 }, 0.0)
            },
            |[x, y]| Position::new(x, y),
        );
        let node = self
            .profile
            .create_node(definition, &id, at)
            .ok_or_else(|| anyhow!("'{definition}' cannot be added to a task"))?;
        self.run(&[GraphCommand::AddNode(node)])?;
        added.insert(name, id);
        Ok(())
    }

    /// What an unwired input holds, as the Properties panel writes it.
    fn set(&mut self, node: &str, pin: &str, value: Value) -> Result<()> {
        let instance = &self.graph.nodes[node];
        let input = instance
            .inputs
            .iter()
            .find(|input| input.id == pin)
            .ok_or_else(|| anyhow!("'{node}' has no input '{pin}'"))?;
        if self
            .graph
            .connections
            .iter()
            .any(|wire| wire.target_node == node && wire.target_pin == pin)
        {
            bail!("'{node}.{pin}' is wired; disconnect it first");
        }
        let value_type = blueprint_api::graphs()
            .and_then(|blueprints| {
                (blueprints.pin_editor)(&instance.node_type, pin, input.data_type())
            })
            .ok_or_else(|| anyhow!("'{node}.{pin}' takes a wire, not a value"))?;
        let value = if value.is_null() {
            None
        } else {
            let value = normalize_pin_value(&value, value_type).into_owned();
            let read = RUNTIME_TYPE_REGISTRY
                .deserialize_json_for_type(value_type, value)
                .map_err(|why| anyhow!("not a {}: {why}", type_said(input.data_type())))?;
            let written = RUNTIME_TYPE_REGISTRY
                .serialize_json_for_any(read.as_ref())
                .map_err(|why| anyhow!("{why}"))?;
            Some(written)
        };
        self.run(&[GraphCommand::SetProperty {
            node: node.to_owned(),
            key: pin.to_owned(),
            value,
        }])?;
        // Its other pins may depend on it.
        self.refresh(node)
    }

    /// As a wire dragged on the canvas: what is in its way goes.
    fn connect(&mut self, from: &PinRef, to: &PinRef) -> Result<()> {
        self.profile
            .can_connect(&self.graph, from, to)
            .map_err(|why| {
                anyhow!(
                    "{}.{} does not fit {}.{}: {why}",
                    from.node,
                    from.pin,
                    to.node,
                    to.pin
                )
            })?;
        let is_exec = self.graph.nodes[&from.node]
            .outputs
            .iter()
            .any(|pin| pin.id == from.pin && pin.data_type().is_execution());
        let mut commands: Vec<GraphCommand> = self
            .graph
            .connections
            .iter()
            .filter(|wire| {
                (wire.target_node == to.node && wire.target_pin == to.pin)
                    || (is_exec && wire.source_node == from.node && wire.source_pin == from.pin)
            })
            .cloned()
            .map(GraphCommand::Disconnect)
            .collect();
        commands.push(GraphCommand::Connect(Connection::new(
            &from.node,
            &from.pin,
            &to.node,
            &to.pin,
            if is_exec {
                ConnectionType::Execution
            } else {
                ConnectionType::Data
            },
        )));
        self.run(&commands)?;
        self.refresh(&from.node)?;
        self.refresh(&to.node)
    }

    fn rename(&mut self, variable: &str, to: &str) -> Result<()> {
        let held = &self.task.variables;
        let id = held
            .iter()
            .find(|it| it.id == variable)
            .or_else(|| held.iter().find(|it| it.name == variable))
            .map(|it| it.id.clone())
            .ok_or_else(|| anyhow!("no variable '{variable}'"))?;
        let to = to.trim();
        // `task_edit::rename_variable` leaves these as they are, in silence.
        if to.is_empty() || to.starts_with("__npc") {
            bail!("'{to}' cannot name a variable");
        }
        if held.iter().any(|other| other.id != id && other.name == to) {
            bail!("another variable is called '{to}'");
        }
        self.task.graph = task_edit::saved(&self.graph);
        task_edit::rename_variable(&mut self.task, &id, to);
        self.graph = task_edit::open(&self.task).map_err(|why| anyhow!("{why}"))?;
        // The profile lists the variables by name.
        self.profile = profile(&self.task)?;
        Ok(())
    }
}
