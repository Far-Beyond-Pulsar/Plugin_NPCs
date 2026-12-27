//! The tests of a behavior: values set by hand, what is chosen with them, and
//! whether it still is.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::*;
use npcs_behavior::cases;
use npcs_behavior::document::{Behavior, Case};
use npcs_behavior::edit;
use npcs_behavior::tree::Value as Held;
use rust_i18n::t;
use serde_json::{Value, json};
use ui::button::Button;
use ui::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use super::{Choose, PropertiesPanel, Write, line, section};
use crate::behavior::editor::BehaviorEditor;

/// A value as a case holds it.
fn held(value: &Held) -> Value {
    match value {
        Held::None => Value::Null,
        Held::Number(number) => json!(number),
        Held::Integer(number) => json!(number),
        Held::YesNo(yes) => json!(yes),
        Held::Text(text) => json!(text),
        Held::Object(object) => json!(object),
        Held::Position(at) => json!(at),
    }
}

fn edit_case(
    editor: &mut BehaviorEditor,
    id: &str,
    field: &str,
    cx: &mut Context<BehaviorEditor>,
    change: impl FnOnce(&mut Case),
) {
    let of = Some(format!("case {id}/{field}"));
    editor.edit("Edit test", of, cx, |behavior| {
        if let Some(case) = behavior.cases.iter_mut().find(|case| case.id == id) {
            change(case);
        }
    });
}

impl PropertiesPanel {
    pub(super) fn tests(
        &mut self,
        behavior: &Behavior,
        editor: &Entity<BehaviorEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let mut panel = section(t!("Npcs.Behavior.Tests.Title").to_string(), cx);
        let (tree, trial) = {
            let editor = editor.read(cx);
            (editor.plan_tree(), editor.trial.clone())
        };
        // A behavior that cannot run has nothing to choose.
        let Some(tree) = tree else {
            return panel.into_any_element();
        };
        for value in &behavior.memory {
            let now = trial.values.get(&value.id).cloned().unwrap_or_else(|| {
                let default = value.default.as_ref();
                default.map_or(Held::None, |json| Held::read(value.value_type, json))
            });
            let key = format!("tests/value/{}", value.id);
            let control =
                self.trial_control(&key, value.id.clone(), value.value_type, now, window, cx);
            panel = panel.child(line(value.name.clone(), control, cx));
        }
        let add: Choose = {
            let tree = tree.clone();
            Rc::new(move |editor, cx| {
                let values: BTreeMap<String, Value> = editor
                    .trial
                    .values
                    .iter()
                    .map(|(id, value)| (id.clone(), held(value)))
                    .collect();
                let chosen = cases::choose(&tree, values.iter());
                let taken = |id: &str| editor.behavior.cases.iter().any(|case| case.id == id);
                let case = Case {
                    id: edit::fresh_id("c", taken),
                    values,
                    cards: chosen.cards,
                    plan: chosen.plan,
                    ..Case::default()
                };
                editor.edit("Add test", None, cx, |behavior| behavior.cases.push(case));
            })
        };
        let add_label = t!("Npcs.Behavior.Tests.Add").to_string();
        let owner = self.editor.clone();
        panel = panel.child(
            Button::new("tests-add")
                .xsmall()
                .icon(IconName::Plus)
                .label(add_label)
                .on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |editor, cx| add(editor, cx));
                }),
        );
        for case in &behavior.cases {
            let id = case.id.clone();
            let failed = cases::failure(&tree, case);
            let name: Write = {
                let id = id.clone();
                Rc::new(move |editor, text, cx| {
                    edit_case(editor, &id, "name", cx, |case| {
                        case.name = text.trim().to_owned()
                    })
                })
            };
            let name = self.text(
                &format!("tests/{id}/name"),
                &case.name,
                &case.id,
                name,
                window,
                cx,
            );
            let expect: Choose = {
                let (id, tree) = (id.clone(), tree.clone());
                Rc::new(move |editor, cx| {
                    edit_case(editor, &id, "expect", cx, |case| {
                        let chosen = cases::choose(&tree, case.values.iter());
                        (case.cards, case.plan) = (chosen.cards, chosen.plan);
                    })
                })
            };
            let load: Choose = {
                let (values, tree) = (case.values.clone(), tree.clone());
                Rc::new(move |editor, cx| {
                    editor.trial.values = values
                        .iter()
                        .filter_map(|(id, json)| {
                            let slot = tree.memory.iter().find(|slot| slot.id == *id)?;
                            Some((id.clone(), Held::read(slot.value_type, json)))
                        })
                        .collect();
                    cx.notify();
                })
            };
            let remove: Choose = {
                let id = id.clone();
                Rc::new(move |editor, cx| {
                    editor.edit("Remove test", None, cx, |behavior| {
                        behavior.cases.retain(|case| case.id != id)
                    })
                })
            };
            let mark = if failed.is_some() { "✗" } else { "✓" };
            let color = if failed.is_some() {
                theme.danger
            } else {
                theme.foreground
            };
            let row = h_flex()
                .w_full()
                .gap_1()
                .child(div().text_color(color).child(mark))
                .child(div().flex_1().min_w_0().child(name))
                .child(self.button(
                    format!("tests/{id}/expect"),
                    IconName::Eye,
                    t!("Npcs.Behavior.Tests.Expect").to_string(),
                    expect,
                ))
                .child(self.button(
                    format!("tests/{id}/load"),
                    IconName::ArrowUp,
                    t!("Npcs.Behavior.Tests.Load").to_string(),
                    load,
                ))
                .child(self.button(
                    format!("tests/{id}/remove"),
                    IconName::Trash,
                    t!("Npcs.Behavior.Remove").to_string(),
                    remove,
                ));
            let mut block = v_flex().w_full().gap_1().child(row);
            if let Some(failed) = failed {
                block = block.child(div().text_xs().text_color(theme.danger).child(failed));
            }
            panel = panel.child(block);
        }
        panel.into_any_element()
    }
}
