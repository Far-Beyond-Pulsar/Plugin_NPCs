//! The task graphs of the open behavior: the list of them, and the one on the
//! canvas.

use std::sync::{Arc, RwLock};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use graphy::{GraphCommand, PinRef};
use graphy_gpui::canvas::{CanvasEvent, GraphCanvas, system_fonts};
use graphy_gpui::profile::connect_new_node_commands;
use graphy_gpui::{Action, GraphProfile as _, dynamic_pin_commands};
use graphy_render::Vec2;
use npcs_behavior::document::{GraphKind, Param, TaskGraph};
use npcs_behavior::{edit, task_edit};
use rust_i18n::t;
use serde_json::Value;
use ui::button::{Button, ButtonVariants as _};
use ui::popup_menu::PopupMenuExt as _;
use ui::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use super::editor::{BehaviorEditor, Selected, graph_theme};
use super::graphs::{self, GraphProblem, Shown, TaskProfile};
use super::memory::{TasksPanel, row};
use super::view::Framed;

/// The task graph on the canvas in place of the tree.
pub struct OpenTask {
    pub id: String,
    pub canvas: Entity<GraphCanvas>,
    pub framed: Framed,
    pub profile: Arc<TaskProfile>,
    shown: Shown,
    _events: Subscription,
}

impl BehaviorEditor {
    pub fn add_task(&mut self, kind: GraphKind, cx: &mut Context<Self>) {
        let id = edit::fresh_id("t", |id| self.behavior.task(id).is_some());
        let prefix = if kind == GraphKind::Task {
            "Task "
        } else {
            "Condition "
        };
        let name = edit::fresh_id(prefix, |name| {
            self.behavior.tasks.iter().any(|task| task.name == name)
        });
        let mut task = TaskGraph {
            id: id.clone(),
            name,
            kind,
            ..TaskGraph::default()
        };
        task.graph = task_edit::saved(&task_edit::blank(&task));
        self.edit("Add task", None, cx, |behavior| behavior.tasks.push(task));
        self.select(Selected::Task(id.clone()), cx);
        self.open_task(&id, cx);
    }

    /// Change a task. Its graph follows its parameters and variables.
    pub fn edit_task(
        &mut self,
        label: &'static str,
        id: &str,
        field: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut TaskGraph),
    ) {
        let id = id.to_owned();
        self.edit(label, Some(format!("{id}/{field}")), cx, move |behavior| {
            let Some(task) = behavior.tasks.iter_mut().find(|task| task.id == id) else {
                return;
            };
            change(task);
            if let Ok(graph) = task_edit::open(task) {
                task.graph = task_edit::saved(&graph);
            }
        });
    }

    pub fn remove_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_owned();
        self.edit("Remove task", None, cx, move |behavior| {
            behavior.tasks.retain(|task| task.id != id)
        });
    }

    pub fn open_task(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.id == id) {
            return;
        }
        let Some(task) = self.behavior.task(id).cloned() else {
            return;
        };
        let graph = match task_edit::open(&task) {
            Ok(graph) => graph,
            Err(why) => {
                self.graph_problems = vec![GraphProblem {
                    task: task.id.clone(),
                    node: None,
                    message: format!("{}: {why}", task.name),
                }];
                cx.notify();
                return;
            }
        };
        let shown: Shown = Arc::new(RwLock::new((task, 0)));
        let Some(profile) = graphs::profile(shown.clone()) else {
            self.failed = Some(t!("Npcs.Behavior.NoBlueprints").to_string());
            cx.notify();
            return;
        };
        let theme = graph_theme(cx);
        let canvas = cx.new(|cx| {
            GraphCanvas::new(graph, profile.clone(), system_fonts(), theme, cx)
                .expect("the bundled canvas font parses")
        });
        let events = cx.subscribe(&canvas, |this, _, event: &CanvasEvent, cx| {
            this.on_task_canvas(event, cx)
        });
        self.open = Some(OpenTask {
            id: id.to_owned(),
            canvas,
            framed: Framed::default(),
            profile,
            shown,
            _events: events,
        });
        self.selected = Selected::Task(id.to_owned());
        cx.notify();
    }

    /// For a host that knows the task by what its author calls it.
    pub fn open_task_named(&mut self, name: &str, cx: &mut Context<Self>) {
        let id = self
            .behavior
            .tasks
            .iter()
            .find(|task| task.name == name)
            .map(|task| task.id.clone());
        if let Some(id) = id {
            self.open_task(&id, cx);
        }
    }

    pub fn close_task(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        if matches!(self.selected, Selected::Step { .. }) {
            self.selected = Selected::Nothing;
        }
        cx.notify();
    }

    /// The canvas in front: a task's, or the tree's.
    pub(super) fn front(&self) -> &Entity<GraphCanvas> {
        self.open.as_ref().map_or(&self.canvas, |open| &open.canvas)
    }

    /// Show the open task as the document has it now.
    pub(super) fn show_task(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let Some(task) = self.behavior.task(&open.id) else {
            return self.close_task(cx);
        };
        let moved = {
            let mut shown = open.shown.write().unwrap_or_else(|held| held.into_inner());
            let moved = shown.0.variables != task.variables || shown.0.params != task.params;
            shown.0 = task.clone();
            shown.1 += u64::from(moved);
            moved
        };
        let Ok(graph) = task_edit::open(task) else {
            return;
        };
        open.canvas.update(cx, |canvas, cx| {
            // What was just done on the canvas is there already.
            if moved || task_edit::saved(canvas.graph()) != task_edit::saved(&graph) {
                canvas.merge_graph(graph, cx);
            }
        });
    }

    pub fn show_problem(&mut self, problem: &GraphProblem, cx: &mut Context<Self>) {
        self.open_task(&problem.task, cx);
        if let (Some(open), Some(node)) = (&self.open, problem.node.clone()) {
            open.canvas.update(cx, |canvas, cx| {
                canvas.select_nodes([node.clone()], cx);
                canvas.center_on(&node, cx);
            });
        }
    }

    /// What an unwired input of a node of the open task holds.
    pub fn set_pin(&mut self, node: &str, pin: &str, value: Value, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let (profile, change) = (
            open.profile.clone(),
            GraphCommand::SetProperty {
                node: node.to_owned(),
                key: pin.to_owned(),
                value: Some(value),
            },
        );
        open.canvas.update(cx, |canvas, cx| {
            // Its other pins may depend on it.
            let mut after = canvas.graph().clone();
            let mut commands = vec![change];
            if graphy_gpui::apply_transaction(&mut after, &commands).is_ok() {
                commands.extend(dynamic_pin_commands(&*profile, &after, node));
            }
            if let Err(error) = canvas.apply("Edit value", &commands, cx) {
                tracing::warn!("a value was not set: {error}");
            }
        });
    }

    fn place(
        &mut self,
        definition: &str,
        at: Vec2,
        source: Option<&PinRef>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else { return };
        let profile = open.profile.clone();
        open.canvas.update(cx, |canvas, cx| {
            let id = edit::fresh_id("n", |id| canvas.graph().nodes.contains_key(id));
            let at = graphy::Position::new(f64::from(at.x), f64::from(at.y));
            let Some(node) = profile.create_node(definition, &id, at) else {
                tracing::warn!("`{definition}` cannot be added to a task");
                return;
            };
            let mut commands = vec![GraphCommand::AddNode(node.clone())];
            if let Some(source) = source {
                commands.extend(connect_new_node_commands(
                    &*profile,
                    canvas.graph(),
                    source,
                    &node,
                ));
            }
            match canvas.apply("Add node", &commands, cx) {
                Ok(()) => canvas.select_nodes([id], cx),
                Err(error) => tracing::warn!("a node was not added: {error}"),
            }
        });
    }

    fn on_task_canvas(&mut self, event: &CanvasEvent, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let id = open.id.clone();
        match event {
            CanvasEvent::Edited { label, .. } => {
                let graph = task_edit::saved(open.canvas.read(cx).graph());
                self.graph_problems.retain(|problem| problem.task != id);
                self.edit(label, None, cx, |behavior| {
                    if let Some(task) = behavior.tasks.iter_mut().find(|task| task.id == id) {
                        task.graph = graph;
                    }
                });
            }
            CanvasEvent::SelectionChanged => {
                let nodes = &open.canvas.read(cx).controller().selection.nodes;
                let mut nodes = nodes.iter();
                self.selected = match (nodes.next(), nodes.next()) {
                    (Some(node), None) => Selected::Step {
                        task: id,
                        node: node.clone(),
                    },
                    _ => Selected::Task(id),
                };
                cx.notify();
            }
            CanvasEvent::NodePicked {
                definition,
                graph_pos,
                source,
            } => self.place(definition, *graph_pos, source.as_ref(), cx),
            CanvasEvent::Request(Action::EditPinWidget { node, .. }) => {
                self.selected = Selected::Step {
                    task: id,
                    node: node.clone(),
                };
                cx.notify();
            }
            CanvasEvent::Rejected(why) => tracing::warn!("an edit of a task was refused: {why}"),
            CanvasEvent::Request(_) | CanvasEvent::ViewChanged => {}
        }
    }

    /// The way back to the tree, over an open task.
    pub(super) fn trail(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let open = self.open.as_ref()?;
        let theme = cx.theme();
        let name = self
            .behavior
            .task(&open.id)
            .map(|task| task.name.clone())
            .unwrap_or_default();
        Some(
            h_flex()
                .w_full()
                .h(px(30.0))
                .px_2()
                .gap_1()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    Button::new("behavior-back")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ArrowLeft)
                        .label(t!("Npcs.Behavior.Tree").to_string())
                        .on_click(cx.listener(|editor, _, _, cx| editor.close_task(cx))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("/"),
                )
                .child(div().text_sm().child(name)),
        )
    }
}

/// A parameter or variable to begin with.
pub fn fresh_param(prefix: &str, held: &[Param], ids: &str) -> Param {
    Param {
        id: edit::fresh_id(ids, |id| held.iter().any(|param| param.id == id)),
        name: edit::fresh_id(prefix, |name| held.iter().any(|param| param.name == name)),
        ..Param::default()
    }
}

impl Render for TasksPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(entity) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        let editor = entity.read(cx);
        let open = editor.open.as_ref().map(|open| open.id.clone());
        let rows = editor
            .behavior
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                let (id, entity) = (task.id.clone(), entity.clone());
                let bad = editor
                    .graph_problems
                    .iter()
                    .any(|problem| problem.task == id);
                let kind = if task.kind == GraphKind::Task {
                    t!("Npcs.Behavior.Task")
                } else {
                    t!("Npcs.Behavior.Condition")
                };
                let chosen =
                    editor.selected == Selected::Task(id.clone()) || open.as_ref() == Some(&id);
                row(("task", index), chosen, cx)
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |editor, cx| editor.open_task(&id, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .when(bad, |name| name.text_color(theme.danger))
                            .child(task.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(kind.to_string()),
                    )
            });
        let rows: Vec<_> = rows.collect();
        let empty = rows.is_empty();
        let add = self.editor.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .justify_between()
                    .p_2()
                    .child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("Npcs.Behavior.TasksHelp").to_string()),
                    )
                    .child(
                        Button::new("task-add")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t!("Npcs.Behavior.AddTask").to_string())
                            .popup_menu(move |menu, _, _| {
                                let item = |kind| {
                                    let add = add.clone();
                                    move |_: &mut Window, cx: &mut App| {
                                        let _ =
                                            add.update(cx, |editor, cx| editor.add_task(kind, cx));
                                    }
                                };
                                menu.menu_handler(
                                    t!("Npcs.Behavior.NewTask").to_string(),
                                    item(GraphKind::Task),
                                )
                                .menu_handler(
                                    t!("Npcs.Behavior.NewCondition").to_string(),
                                    item(GraphKind::Condition),
                                )
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("task-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |list| {
                        list.child(
                            div()
                                .px_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t!("Npcs.Behavior.NoTasks").to_string()),
                        )
                    }),
            )
            .into_any_element()
    }
}
