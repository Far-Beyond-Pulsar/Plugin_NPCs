//! The left column: what the NPC knows, and the tree as a list.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_behavior::document::ValueType;
use npcs_behavior::edit;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::{Panel, PanelEvent};
use ui::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use super::editor::{BehaviorEditor, Selected};
use super::view::watch;

pub const TYPES: [ValueType; 6] = [
    ValueType::Object,
    ValueType::Position,
    ValueType::Number,
    ValueType::Integer,
    ValueType::YesNo,
    ValueType::Text,
];

pub fn type_title(value_type: ValueType) -> String {
    let key = match value_type {
        ValueType::Number => "Npcs.Behavior.Type.Number",
        ValueType::Integer => "Npcs.Behavior.Type.Integer",
        ValueType::YesNo => "Npcs.Behavior.Type.YesNo",
        ValueType::Text => "Npcs.Behavior.Type.Text",
        ValueType::Object => "Npcs.Behavior.Type.Object",
        ValueType::Position => "Npcs.Behavior.Type.Position",
    };
    t!(key).to_string()
}

/// What a memory value filled by `sense` holds, as a level designer says it.
pub fn sense_title(sense: &str) -> String {
    match sense {
        "seen" => t!("Npcs.Behavior.Sense.Seen").to_string(),
        "heard" => t!("Npcs.Behavior.Sense.Heard").to_string(),
        "attacker" => t!("Npcs.Behavior.Sense.Attacker").to_string(),
        "nearest" => t!("Npcs.Behavior.Sense.Nearest").to_string(),
        other => other.to_owned(),
    }
}

macro_rules! panel {
    ($name:ident, $id:literal, $title:literal) => {
        pub struct $name {
            pub(super) editor: WeakEntity<BehaviorEditor>,
            focus: FocusHandle,
        }

        impl $name {
            pub fn new(editor: WeakEntity<BehaviorEditor>, cx: &mut Context<Self>) -> Self {
                watch(&editor, cx);
                Self {
                    editor,
                    focus: cx.focus_handle(),
                }
            }
        }

        impl EventEmitter<PanelEvent> for $name {}

        impl Focusable for $name {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus.clone()
            }
        }

        impl Panel for $name {
            fn panel_name(&self) -> &'static str {
                $id
            }

            /// There is no menu to open it again from.
            fn closable(&self, _: &App) -> bool {
                false
            }

            fn title(&self, _: &Window, _: &App) -> AnyElement {
                t!($title).to_string().into_any_element()
            }
        }
    };
}

panel!(MemoryPanel, "behavior-memory", "Npcs.Behavior.Memory");
panel!(TasksPanel, "behavior-tasks", "Npcs.Behavior.Tasks");
panel!(OutlinePanel, "behavior-outline", "Npcs.Behavior.Outline");

pub(super) fn row(id: (&'static str, usize), chosen: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let hover = theme.list_hover;
    h_flex()
        .id(id)
        .w_full()
        .px_3()
        .py_1()
        .gap_2()
        .cursor_pointer()
        .when(chosen, |row| row.bg(theme.list_active))
        .hover(move |row| row.bg(hover))
}

impl Render for MemoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(entity) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        let editor = entity.read(cx);
        let rows = editor
            .behavior
            .memory
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let (id, entity) = (value.id.clone(), entity.clone());
                let now = editor.remembered(&value.id).map(str::to_owned);
                let about = match &value.filled_by {
                    _ if now.is_some() => now.unwrap_or_default(),
                    Some(by) => sense_title(&by.sense),
                    None if value.per_npc => t!("Npcs.Behavior.PerNpc").to_string(),
                    None => type_title(value.value_type),
                };
                row(
                    ("memory", index),
                    editor.selected == Selected::Memory(value.id.clone()),
                    cx,
                )
                .on_click(move |_, _, cx| {
                    entity.update(cx, |editor, cx| {
                        editor.select(Selected::Memory(id.clone()), cx)
                    })
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(value.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(about),
                )
            });
        let rows: Vec<_> = rows.collect();
        let empty = rows.is_empty();
        let add = entity.clone();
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
                            .child(t!("Npcs.Behavior.MemoryHelp").to_string()),
                    )
                    .child(
                        Button::new("memory-add")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t!("Npcs.Behavior.AddMemory").to_string())
                            .on_click(move |_, _, cx| {
                                add.update(cx, |editor, cx| editor.add_memory(cx))
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("memory-rows")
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
                                .child(t!("Npcs.Behavior.NoMemory").to_string()),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for OutlinePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(entity) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        let editor = entity.read(cx);
        let rows =
            edit::outline(&editor.behavior)
                .into_iter()
                .enumerate()
                .map(|(index, (id, depth))| {
                    let node = &editor.behavior.nodes[id];
                    let (id, entity) = (id.to_owned(), entity.clone());
                    let bad = editor
                        .problems
                        .iter()
                        .any(|problem| problem.node.as_ref() == Some(&id));
                    row(
                        ("outline", index),
                        editor.selected == Selected::Card(id.clone()),
                        cx,
                    )
                    .pl(px(12.0 + 14.0 * depth as f32))
                    .on_click(move |_, _, cx| {
                        entity.update(cx, |editor, cx| editor.show_card(&id, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .when(bad, |name| name.text_color(theme.danger))
                            .child(super::title_shown(&editor.behavior, node)),
                    )
                });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .id("outline-rows")
            .size_full()
            .py_1()
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    }
}
