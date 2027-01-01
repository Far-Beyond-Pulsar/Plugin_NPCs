//! Task graphs on the shared canvas, and what they compile to.
//!
//! The nodes and the compiler are the Blueprint plugin's (`blueprint_api`);
//! a task adds Task Input, Finish Task and its own variables.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use blueprint_api::{Compiled, Source, Variable};
use graphy::{
    Compatibility, DataType, GraphCommand, GraphDescription, NodeInstance, PinInstance, PinRef,
    Position, TypeResolver,
};
use graphy_gpui::canvas::GpuiProfile;
use graphy_gpui::{CatalogEntry, DragMatch, GraphProfile, PinUpdate};
use graphy_render::presenter::{NodePresentation, PinStyle, Presenter, WireStyle};
use graphy_render::{PinSide, PinWidget};
use npcs_behavior::document::{Behavior, GraphKind, Input, TaskGraph};
use npcs_behavior::kinds::{self, Holds};
use npcs_behavior::names::{FINISH_NODE, INPUT_NODE};
use npcs_behavior::task_edit;
use npcs_behavior::task_graph::lower;
use npcs_behavior::tree::GraphRef;
use npcs_component::scripts;
use plugin_editor_api::file_types::{CookContext, CookOutput, CookedFile};
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::{Builder, JobContext, Resources};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use super::canvas::{ORDER, OWN};

/// The task a canvas shows, for its profile.
pub type Shown = Arc<RwLock<(TaskGraph, u64)>>;

/// The canvas profile for `task`; `None` where Blueprints are not enabled.
pub fn profile(task: Shown) -> Option<Arc<TaskProfile>> {
    let blueprint = (blueprint_api::graphs()?.profile)();
    Some(Arc::new(TaskProfile {
        looks: Looks {
            blueprint: blueprint.clone(),
            task: task.clone(),
        },
        blueprint,
        task,
    }))
}

pub struct TaskProfile {
    blueprint: Arc<dyn GpuiProfile>,
    task: Shown,
    looks: Looks,
}

struct Looks {
    blueprint: Arc<dyn GpuiProfile>,
    task: Shown,
}

fn of(task: &Shown) -> std::sync::RwLockReadGuard<'_, (TaskGraph, u64)> {
    task.read().unwrap_or_else(|held| held.into_inner())
}

fn is_condition(task: &Shown) -> bool {
    of(task).0.kind == GraphKind::Condition
}

impl Presenter for Looks {
    fn node(&self, node: &NodeInstance) -> NodePresentation {
        let title = match node.node_type.as_str() {
            INPUT_NODE if is_condition(&self.task) => {
                t!("Npcs.Behavior.ConditionInput").to_string()
            }
            INPUT_NODE => t!("Npcs.Behavior.TaskInput").to_string(),
            FINISH_NODE if is_condition(&self.task) => t!("Npcs.Behavior.Result").to_string(),
            FINISH_NODE => t!("Npcs.Behavior.FinishTask").to_string(),
            other => {
                let named = [
                    ("get_", "Npcs.Behavior.Get"),
                    ("set_", "Npcs.Behavior.SetTo"),
                ];
                let known = |name: &str| {
                    of(&self.task)
                        .0
                        .variables
                        .iter()
                        .any(|variable| variable.name == name)
                };
                let title = named.into_iter().find_map(|(does, key)| {
                    let name = other.strip_prefix(does).filter(|name| known(name))?;
                    Some(t!(key, what = name).to_string())
                });
                return match title {
                    Some(title) => NodePresentation::card(title, ORDER),
                    None => self.blueprint.presenter().node(node),
                };
            }
        };
        NodePresentation::card(title, OWN)
    }

    fn pin(&self, node: &NodeInstance, pin: &PinInstance, side: PinSide) -> PinStyle {
        self.blueprint.presenter().pin(node, pin, side)
    }

    fn pin_label(&self, node: &NodeInstance, pin: &PinInstance, side: PinSide) -> String {
        self.blueprint.presenter().pin_label(node, pin, side)
    }

    fn pin_widget(
        &self,
        node: &NodeInstance,
        pin: &PinInstance,
        side: PinSide,
    ) -> Option<PinWidget> {
        self.blueprint.presenter().pin_widget(node, pin, side)
    }

    fn wire(&self, wire: &graphy::Connection, from: &PinStyle) -> WireStyle {
        self.blueprint.presenter().wire(wire, from)
    }

    fn comment(
        &self,
        index: usize,
        comment: &graphy::core::GraphComment,
    ) -> graphy_render::presenter::CommentPresentation {
        self.blueprint.presenter().comment(index, comment)
    }
}

impl TypeResolver for Looks {
    fn compatibility(&self, from: &DataType, to: &DataType) -> Compatibility {
        self.blueprint.type_resolver().compatibility(from, to)
    }
}

impl GraphProfile for TaskProfile {
    fn id(&self) -> &str {
        "npcs.task"
    }

    fn presenter(&self) -> &dyn Presenter {
        &self.looks
    }

    fn type_resolver(&self) -> &dyn TypeResolver {
        &self.looks
    }

    fn can_connect(
        &self,
        graph: &GraphDescription,
        from: &PinRef,
        to: &PinRef,
    ) -> Result<(), String> {
        self.blueprint.can_connect(graph, from, to)
    }

    fn catalog(&self) -> Vec<CatalogEntry> {
        let shown = of(&self.task);
        let task = &shown.0;
        let entry =
            |definition: String, title: String, category: String, color, inputs| CatalogEntry {
                definition,
                title,
                category,
                color: Some(color),
                inputs: Some(inputs),
                ..CatalogEntry::default()
            };
        let (title, kind) = match task.kind {
            GraphKind::Task => ("Npcs.Behavior.FinishTask", "Npcs.Behavior.Task"),
            GraphKind::Condition => ("Npcs.Behavior.Result", "Npcs.Behavior.Condition"),
        };
        let ends = vec![DataType::Exec, DataType::typed("bool")];
        let mut entries = vec![entry(
            FINISH_NODE.into(),
            t!(title).to_string(),
            t!(kind).to_string(),
            OWN,
            ends,
        )];
        for variable in &task.variables {
            let category = || t!("Npcs.Behavior.Variables").to_string();
            let name = &variable.name;
            let written = vec![
                DataType::Exec,
                DataType::typed(npcs_behavior::task_graph::type_name(variable.value_type)),
            ];
            entries.push(entry(
                format!("get_{name}"),
                t!("Npcs.Behavior.Get", what = name).to_string(),
                category(),
                ORDER,
                Vec::new(),
            ));
            entries.push(entry(
                format!("set_{name}"),
                t!("Npcs.Behavior.SetTo", what = name).to_string(),
                category(),
                ORDER,
                written,
            ));
        }
        // A task is started by its tree, not by an event.
        // The headings are translated, so the events' one is read off the entry
        // under it that adds an event (`blueprint_editor`'s ADD_CUSTOM_EVENT).
        let catalog = self.blueprint.catalog();
        let events = catalog
            .iter()
            .find(|entry| entry.definition == "__add_custom_event__")
            .map(|entry| entry.category.clone());
        entries.extend(
            catalog
                .into_iter()
                .filter(|entry| Some(&entry.category) != events.as_ref()),
        );
        entries
    }

    fn catalog_loading(&self) -> bool {
        self.blueprint.catalog_loading()
    }

    fn catalog_version(&self) -> u64 {
        self.blueprint.catalog_version() + of(&self.task).1
    }

    fn drag_match(&self, entry: &CatalogEntry, from: &DataType) -> Option<DragMatch> {
        self.blueprint.drag_match(entry, from)
    }

    fn create_node(&self, definition: &str, id: &str, at: Position) -> Option<NodeInstance> {
        let shown = of(&self.task);
        if definition == FINISH_NODE {
            return Some(task_edit::finish_node(shown.0.kind, id, at));
        }
        task_edit::variable_node(&shown.0, definition, id, at)
            .or_else(|| self.blueprint.create_node(definition, id, at))
    }

    fn create_reroute(&self, id: &str, at: Position, data_type: &DataType) -> NodeInstance {
        self.blueprint.create_reroute(id, at, data_type)
    }

    fn refresh_pins(&self, graph: &GraphDescription, node: &str) -> Option<PinUpdate> {
        self.blueprint.refresh_pins(graph, node)
    }

    fn pin_commands(&self, graph: &GraphDescription, node: &str) -> Vec<GraphCommand> {
        self.blueprint.pin_commands(graph, node)
    }

    fn is_deletable(&self, node: &NodeInstance) -> bool {
        node.node_type != INPUT_NODE && self.blueprint.is_deletable(node)
    }
}

impl GpuiProfile for TaskProfile {}

/// Something to fix in a task's graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphProblem {
    pub task: String,
    pub node: Option<String>,
    pub message: String,
}

/// The script module `graph`, which is `task`.
fn compile(graph: &GraphRef, task: &TaskGraph) -> Result<Compiled, Vec<GraphProblem>> {
    let problem = |node: Option<String>, message: String| GraphProblem {
        task: task.id.clone(),
        // A node made from one of the author's names it before the colons.
        node: node.map(|node| node.split("::").next().unwrap_or_default().to_owned()),
        message: format!("{}: {message}", task.name),
    };
    let lowered = lower(task).map_err(|problems| {
        problems
            .into_iter()
            .map(|found| problem(found.node, found.message))
            .collect::<Vec<_>>()
    })?;
    let blueprints = blueprint_api::graphs()
        .ok_or_else(|| vec![problem(None, t!("Npcs.Behavior.NoBlueprints").to_string())])?;
    let variables = lowered.variables.into_iter().map(|variable| Variable {
        id: variable.id,
        name: variable.name,
        type_name: variable.type_name.to_owned(),
        default: variable.default,
    });
    let variables: Vec<Variable> = variables.collect();
    let name = scripts::class_name(graph);
    let source = Source {
        name: &name,
        graph: &lowered.graph,
        variables: &variables,
    };
    (blueprints.compile)(&source).map_err(|problems| {
        problems
            .into_iter()
            .map(|found| problem(found.node, found.message))
            .collect()
    })
}

fn reference(file: &str, task: &TaskGraph) -> GraphRef {
    GraphRef {
        behavior: file.to_owned(),
        task: task.id.clone(),
    }
}

/// What is wrong with the graphs of the behavior in `file`.
pub fn check(file: &str, behavior: &Behavior) -> Vec<GraphProblem> {
    behavior
        .tasks
        .iter()
        .filter_map(|task| compile(&reference(file, task), task).err())
        .flatten()
        .collect()
}

/// For a game that runs in the editor.
pub fn compile_for_play(graph: &GraphRef, task: &TaskGraph) -> Result<Vec<u8>, String> {
    let compiled = compile(graph, task).map_err(|problems| said(&problems))?;
    Ok(compiled.binary)
}

fn said(problems: &[GraphProblem]) -> String {
    problems
        .iter()
        .map(|problem| problem.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

/// A navmesh in a packaged game: its tiles, and the project's bodies and
/// kinds of ground, which its numbers refer to.
pub fn cook_navmesh(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let bytes =
        engine_fs::virtual_fs::read_file(context.source_path).map_err(|error| error.to_string())?;
    let types = npcs_component::types::FILE;
    let uses =
        engine_fs::virtual_fs::is_file(&context.project_root.join(types)).then(|| types.to_owned());
    Ok(CookOutput::new(
        vec![CookedFile {
            path: context.content_path.to_path_buf(),
            bytes,
        }],
        uses.into_iter().collect(),
    ))
}

/// The project's bodies and kinds of ground in a packaged game: as they are.
pub fn cook_types(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let bytes =
        engine_fs::virtual_fs::read_file(context.source_path).map_err(|error| error.to_string())?;
    let path = context.content_path.to_path_buf();
    Ok(CookOutput::new(
        vec![CookedFile { path, bytes }],
        Vec::new(),
    ))
}

/// A behavior file's text and where the package holds it.
#[derive(Serialize, Deserialize)]
struct CookInput {
    content_path: PathBuf,
    text: String,
}

pub const COOK_BUILDER: &str = "npcs.cook_behavior";

/// The builder, as the plugin's root registers it. It compiles the task graphs
/// with the Blueprint plugin's compiler, which its host must have loaded.
pub const fn cook_builder(origin: &'static str) -> Builder {
    Builder {
        origin,
        id: COOK_BUILDER,
        version: 1,
        lane: LaneKind::Cpu,
        build: cook_build,
    }
}

static COOK: Builder = cook_builder(env!("CARGO_PKG_NAME"));

fn cook_build(_: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
    let input: CookInput = pulsar_nebula::decode(input)?;
    pulsar_nebula::encode(&transform(input)?)
}

/// A behavior in a packaged game: the file, its graphs compiled, and what it
/// uses.
fn transform(input: CookInput) -> Result<CookOutput, String> {
    let mut behavior = Behavior::load(&input.text).map_err(|error| error.to_string())?;
    // In the game it is called by where the package puts it.
    let file = input.content_path.to_string_lossy().replace('\\', "/");
    let mut uses = Vec::new();
    for node in behavior.nodes.values_mut() {
        let fields = kinds::kind(&node.kind)
            .into_iter()
            .flat_map(|kind| kind.fields);
        for field in fields.filter(|field| matches!(field.holds, Holds::Asset(_))) {
            let Some(Input::Fixed(serde_json::Value::String(path))) =
                node.settings.get_mut(field.id)
            else {
                continue;
            };
            if !path.is_empty() {
                uses.push(path.clone());
                *path = format!("assets/{}", path.trim_start_matches("assets/"));
            }
        }
    }
    uses.sort();
    uses.dedup();
    let mut files = vec![CookedFile {
        path: input.content_path.clone(),
        bytes: behavior.save().into_bytes(),
    }];
    for task in &behavior.tasks {
        let graph = reference(&file, task);
        let compiled =
            compile(&graph, task).map_err(|problems| format!("{file}: {}", said(&problems)))?;
        files.push(CookedFile {
            path: scripts::cooked_path(&graph).into(),
            bytes: compiled.binary,
        });
    }
    Ok(CookOutput::new(files, uses))
}

/// The behavior's file type cook: a Nebula job, here or on the cluster.
pub fn cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let failed = |error: String| format!("{}: {error}", context.source_path.display());
    let text = engine_fs::virtual_fs::read_to_string(context.source_path)
        .map_err(|error| failed(error.to_string()))?;
    let input = CookInput {
        content_path: context.content_path.to_path_buf(),
        text,
    };
    let title = format!("Cook {}", context.content_path.display());
    pulsar_nebula::call(&COOK, title, &input).map_err(failed)
}
