//! Properties of a task graph, and of a node in it.

use std::any::Any;
use std::sync::Arc;

use npcs_behavior::task_edit;
use pulsar_reflection::RUNTIME_TYPE_REGISTRY;
use ui_common::inspector::normalize_pin_value;
use ui_common::render_property_row_runtime;

use super::super::tasks::fresh_param;
use super::*;

/// Whose parameters or variables a list is of.
#[derive(Clone)]
pub(super) enum Holder {
    /// A task graph, and which of its lists.
    Graph(String, fn(&mut TaskGraph) -> &mut Vec<Param>),
    /// The card of a Task of a Task Network.
    Task(String),
}

impl Holder {
    fn id(&self) -> &str {
        let (Self::Graph(id, _) | Self::Task(id)) = self;
        id
    }

    fn edit(
        &self,
        editor: &mut BehaviorEditor,
        label: &'static str,
        field: &str,
        cx: &mut Context<BehaviorEditor>,
        change: impl FnOnce(&mut Vec<Param>),
    ) {
        match self {
            Self::Graph(id, list) => {
                editor.edit_task(label, id, field, cx, |task| change(list(task)))
            }
            Self::Task(id) => {
                let field = format!("task_params/{field}");
                editor.edit_card(label, id, &field, cx, |node| change(&mut node.task_params))
            }
        }
    }

    /// One more, that shares no id or name with those it `held`.
    fn fresh(&self, editor: &BehaviorEditor, held: &[Param], ids: &str) -> Param {
        match self {
            Self::Graph(..) => fresh_param("Value ", held, ids),
            Self::Task(_) => edit::fresh_task_param(&editor.behavior, held),
        }
    }
}

impl PropertiesPanel {
    pub(super) fn task(
        &mut self,
        id: &str,
        behavior: &Behavior,
        problems: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(task) = behavior.task(id) else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let owned = id.to_owned();
        let name: Write = Rc::new(move |editor, text, cx| {
            editor.edit_task("Rename", &owned, "name", cx, |task| {
                task.name = text.trim().to_owned()
            })
        });
        let name = self.text(&format!("{id}/name"), &task.name, "", name, window, cx);
        let help = if task.kind == GraphKind::Task {
            t!("Npcs.Behavior.TaskHelp")
        } else {
            t!("Npcs.Behavior.ConditionHelp")
        };
        let owned = id.to_owned();
        let remove: Choose = Rc::new(move |editor, cx| editor.remove_task(&owned, cx));
        let params = self.list(
            Holder::Graph(id.to_owned(), |task| &mut task.params),
            t!("Npcs.Behavior.Parameters").to_string(),
            t!("Npcs.Behavior.AddParameter").to_string(),
            "p",
            &task.params,
            window,
            cx,
        );
        let variables = self.list(
            Holder::Graph(id.to_owned(), |task| &mut task.variables),
            t!("Npcs.Behavior.Variables").to_string(),
            t!("Npcs.Behavior.AddVariable").to_string(),
            "v",
            &task.variables,
            window,
            cx,
        );
        v_flex()
            .w_full()
            .gap_2()
            .child(name)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(help.to_string()),
            )
            .children(problems.iter().map(|problem| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(problem.clone())
            }))
            .child(params)
            .child(variables)
            .child(
                h_flex().pt_2().child(
                    self.button(
                        format!("{id}/remove"),
                        IconName::Trash,
                        t!("Npcs.Behavior.Remove").to_string(),
                        remove,
                    )
                    .label(t!("Npcs.Behavior.Remove").to_string()),
                ),
            )
            .into_any_element()
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn list(
        &mut self,
        holder: Holder,
        title: String,
        add: String,
        ids: &'static str,
        held: &[Param],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme().clone();
        let task = holder.id();
        let mut panel = section(title, cx);
        for param in held {
            let key = |what: &str| format!("{task}/{}/{what}", param.id);
            // An edit of this one, wherever it is in the list by then.
            let change = |label: &'static str, what: &str| {
                let (holder, id, field) = (
                    holder.clone(),
                    param.id.clone(),
                    format!("{}/{what}", param.id),
                );
                move |editor: &mut BehaviorEditor,
                      cx: &mut Context<BehaviorEditor>,
                      change: &dyn Fn(&mut Param)| {
                    holder.edit(editor, label, &field, cx, |held| {
                        if let Some(param) = held.iter_mut().find(|param| param.id == id) {
                            change(param);
                        }
                    });
                }
            };
            let name: Write = if ids == "v" {
                // The nodes that use a variable name it.
                let (task, id) = (task.to_owned(), param.id.clone());
                Rc::new(move |editor, text, cx| {
                    editor.edit_task("Rename", &task, &format!("{id}/name"), cx, |task| {
                        task_edit::rename_variable(task, &id, &text)
                    })
                })
            } else {
                let change = change("Rename", "name");
                Rc::new(move |editor, text, cx| {
                    change(editor, cx, &|param| param.name = text.trim().to_owned())
                })
            };
            let name = self.text(&key("name"), &param.name, "", name, window, cx);
            let types = TYPES.map(|value_type| {
                let change = change("Change type", "type");
                let choose: Choose = Rc::new(move |editor, cx| {
                    change(editor, cx, &|param| {
                        (param.value_type, param.default) = (value_type, None)
                    })
                });
                (type_title(value_type), choose)
            });
            let types = self.menu(key("type"), type_title(param.value_type), types.into());
            let (owned, id) = (holder.clone(), param.id.clone());
            let remove: Choose = Rc::new(move |editor, cx| {
                owned.edit(editor, "Remove", "remove", cx, |held| {
                    held.retain(|param| param.id != id)
                })
            });
            let mut card = v_flex()
                .w_full()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.4))
                .child(
                    h_flex()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(name))
                        .child(self.button(
                            key("remove"),
                            IconName::Trash,
                            t!("Npcs.Behavior.Remove").to_string(),
                            remove,
                        )),
                )
                .child(line(t!("Npcs.Behavior.Holds").to_string(), types, cx));
            // An object is given by the card, never by default.
            if param.value_type != ValueType::Object {
                let (value_type, change) = (param.value_type, change("Edit default", "default"));
                let write: Write = Rc::new(move |editor, text, cx| {
                    let new = typed(value_type, &text);
                    if new.is_some() || text.trim().is_empty() {
                        let new = new.filter(|_| !text.trim().is_empty());
                        change(editor, cx, &|param| param.default = new.clone());
                    }
                });
                let hint = if value_type == ValueType::Position {
                    "0, 0, 0"
                } else {
                    ""
                };
                let now = param.default.as_ref().map(shown).unwrap_or_default();
                let control = self.text(
                    &format!("{}/{value_type:?}", key("default")),
                    &now,
                    hint,
                    write,
                    window,
                    cx,
                );
                card = card.child(line(t!("Npcs.Behavior.BeginsAs").to_string(), control, cx));
            }
            panel = panel.child(card);
        }
        let (owned, taken) = (holder.clone(), held.to_vec());
        let new: Choose = Rc::new(move |editor, cx| {
            let param = owned.fresh(editor, &taken, ids);
            owned.edit(editor, "Add", "add", cx, |held| held.push(param));
        });
        panel.child(self.add(format!("{task}/{ids}/add"), add, new))
    }

    /// The unwired inputs of a node of the open task.
    pub(super) fn step(
        &mut self,
        node: &str,
        editor: &Entity<BehaviorEditor>,
        problems: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (theme, muted) = (cx.theme().clone(), cx.theme().muted_foreground);
        let Some((instance, title, wired)) = ({
            let editor = editor.read(cx);
            editor.open.as_ref().and_then(|open| {
                let graph = open.canvas.read(cx).graph();
                let instance = graph.nodes.get(node)?.clone();
                let wires = graph
                    .connections
                    .iter()
                    .filter(|wire| wire.target_node == node);
                let title = graphy_gpui::GraphProfile::presenter(&*open.profile)
                    .node(&instance)
                    .title;
                Some((
                    instance,
                    title,
                    wires
                        .map(|wire| wire.target_pin.clone())
                        .collect::<Vec<_>>(),
                ))
            })
        }) else {
            return div().into_any_element();
        };
        let mut panel = v_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(problems.iter().map(|problem| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(problem.clone())
            }));
        let mut any = false;
        for pin in instance
            .inputs
            .iter()
            .filter(|pin| !wired.contains(&pin.id))
        {
            let Some(value_type) = blueprint_api::graphs().and_then(|blueprints| {
                (blueprints.pin_editor)(&instance.node_type, &pin.id, pin.data_type())
            }) else {
                continue;
            };
            any = true;
            let now = instance
                .properties
                .get(&pin.id)
                .map(|value| normalize_pin_value(value, value_type).into_owned())
                .unwrap_or_default();
            let now: Box<dyn Any> =
                match RUNTIME_TYPE_REGISTRY.deserialize_json_for_type(value_type, now.clone()) {
                    Ok(value) if !now.is_null() => value,
                    _ => Box::new(()),
                };
            let (editor, to, id) = (editor.clone(), node.to_owned(), pin.id.clone());
            let write = Arc::new(
                move |value: Box<dyn Any + Send>, _: &mut Window, cx: &mut App| {
                    if let Ok(value) = RUNTIME_TYPE_REGISTRY.serialize_json_for_any(value.as_ref())
                    {
                        editor.update(cx, |editor, cx| editor.set_pin(&to, &id, value, cx));
                    }
                },
            );
            let label = if pin.pin.name.is_empty() {
                &pin.id
            } else {
                &pin.pin.name
            };
            panel = panel.child(render_property_row_runtime(
                &mut self.pins,
                "npc-pin",
                node,
                &instance.node_type,
                label,
                &pin.id,
                value_type,
                now.as_ref(),
                write,
                window,
                cx,
            ));
        }
        panel
            .when(!any, |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("Npcs.Behavior.NothingToSet").to_string()),
                )
            })
            .into_any_element()
    }
}
