//! The selected NPC's own memory values, in the Navigation panel: those its
//! behavior sets on each NPC, with what this one has instead. An empty field
//! leaves the behavior's value.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::*;
use npcs_behavior::document::{Behavior, ValueType};
use npcs_component::AiControllerComponent;
use npcs_component::controller::{AI_CONTROLLER_CLASS_NAME, MemoryValues};
use rust_i18n::t;
use serde_json::Value as Json;
use ui::input::{InputEvent, InputState, TextInput};
use ui::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use ui_level_editor::LevelEditorState;
use ui_level_editor::commands::{SceneCommand, execute_command};

use engine_backend::scene::{SceneWorldExt as _, attachments};

use crate::panel::NavigationPanel;

/// A memory value an NPC can have its own of.
#[derive(Clone, PartialEq)]
pub struct Slot {
    name: String,
    value_type: ValueType,
}

/// The NPC whose values are shown.
#[derive(Clone, PartialEq)]
pub struct Selected {
    object: String,
    component: usize,
    file: String,
    values: MemoryValues,
}

#[derive(Default)]
pub struct Memory {
    /// By project-relative file; `None` while it is read.
    slots: HashMap<String, Option<Vec<Slot>>>,
    selected: Option<Selected>,
    fields: HashMap<String, Entity<InputState>>,
}

/// The first selected object that runs a behavior.
pub fn selected(state: &LevelEditorState) -> Option<Selected> {
    let world = state.scene.world();
    state.scene.selected_objects().into_iter().find_map(|id| {
        let object = world.entity_for(&id)?;
        let instances = attachments::instances(&world, object).into_iter();
        instances.enumerate().find_map(|(component, instance)| {
            let controller = world.get::<AiControllerComponent>(instance)?;
            Some(Selected {
                object: id.clone(),
                component,
                file: controller.behavior_asset.trim().replace('\\', "/"),
                values: controller.values.clone(),
            })
        })
    })
}

/// The values `file` sets on each NPC.
fn read(file: PathBuf) -> Vec<Slot> {
    let text = engine_fs::virtual_fs::read_file(&file)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let behavior = text.and_then(|text| Behavior::load(&text).ok());
    let memory = behavior.map(|behavior| behavior.memory).unwrap_or_default();
    memory
        .into_iter()
        .filter(|value| value.per_npc)
        .map(|value| Slot {
            name: value.name,
            value_type: value.value_type,
        })
        .collect()
}

/// `text` as a value of `value_type`; `Err` while it is not one yet.
fn parse(value_type: ValueType, text: &str) -> Result<Option<Json>, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let number = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or(())
    };
    let value = match value_type {
        ValueType::Number => number(text)?.into(),
        ValueType::Integer => text.parse::<i64>().map_err(|_| ())?.into(),
        ValueType::YesNo => text
            .to_ascii_lowercase()
            .parse::<bool>()
            .map_err(|_| ())?
            .into(),
        ValueType::Position => {
            let parts: Result<Vec<f64>, ()> = text.split(',').map(number).collect();
            match parts?[..] {
                [x, y, z] => vec![x, y, z].into(),
                _ => return Err(()),
            }
        }
        // Text as it is; an object by its id in the level.
        _ => text.into(),
    };
    Ok(Some(value))
}

/// What a field shows of `value`.
fn shown(value: Option<&Json>) -> String {
    match value {
        None => String::new(),
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(parts)) => {
            let parts: Vec<String> = parts.iter().map(Json::to_string).collect();
            parts.join(", ")
        }
        Some(value) => value.to_string(),
    }
}

impl Memory {
    /// Follow the selection; whether what is shown changed. A file that is not
    /// known is read off the frame.
    pub fn follow(&mut self, now: Option<Selected>, cx: &mut Context<NavigationPanel>) -> bool {
        if self.selected == now {
            return false;
        }
        let other =
            self.selected.as_ref().map(|it| &it.object) != now.as_ref().map(|it| &it.object);
        if other {
            // Read again for another NPC: the file may have changed.
            self.slots.clear();
            self.fields.clear();
        }
        self.selected = now;
        let Some(file) = self.selected.as_ref().map(|it| it.file.clone()) else {
            return true;
        };
        let root = engine_state::get_project_path();
        if let Some(root) = root.filter(|_| !file.is_empty() && !self.slots.contains_key(&file)) {
            self.slots.insert(file.clone(), None);
            let path = PathBuf::from(root).join(&file);
            let reading = cx.background_executor().spawn(async move { read(path) });
            cx.spawn(async move |panel, cx| {
                let slots = reading.await;
                let _ = panel.update(cx, |panel, cx| {
                    panel.memory.slots.insert(file, Some(slots));
                    cx.notify();
                });
            })
            .detach();
        }
        true
    }

    /// The section, when the selected NPC has values of its own to set.
    pub fn section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<NavigationPanel>,
    ) -> Option<Div> {
        let selected = self.selected.clone()?;
        let slots = self.slots.get(&selected.file)?.clone()?;
        if slots.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let mut section = v_flex()
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .border_t_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(t!("Npcs.Navigation.Memory").to_string()),
            );
        for slot in slots {
            let now = shown(selected.values.0.get(&slot.name));
            let field = self.field(&slot, now, window, cx);
            section = section.child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(96.0)).truncate().text_sm().child(slot.name))
                    .child(div().flex_1().child(field)),
            );
        }
        Some(section)
    }

    fn field(
        &mut self,
        slot: &Slot,
        now: String,
        window: &mut Window,
        cx: &mut Context<NavigationPanel>,
    ) -> TextInput {
        if let Some(field) = self.fields.get(&slot.name) {
            // What is being typed is not touched.
            if !field.read(cx).focus_handle(cx).is_focused(window) && field.read(cx).text() != &*now
            {
                field.update(cx, |field, cx| field.set_value(now, window, cx));
            }
            return TextInput::new(field).xsmall();
        }
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx);
            field.set_value(now, window, cx);
            field
        });
        let slot_of = slot.clone();
        cx.subscribe_in(
            &field,
            window,
            move |panel, field, event: &InputEvent, _, cx| {
                // One edit for what was typed, not one for each letter.
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let text = field.read(cx).text().to_string();
                    panel.set_memory(&slot_of, &text);
                    cx.notify();
                }
            },
        )
        .detach();
        let input = TextInput::new(&field).xsmall();
        self.fields.insert(slot.name.clone(), field);
        input
    }

    /// Set the shown NPC's own value of `slot` to what `text` says, as one
    /// undo step; nothing when it says no value of its type.
    pub fn set(&mut self, state: &mut LevelEditorState, slot: &Slot, text: &str) {
        let Some(selected) = &mut self.selected else {
            return;
        };
        let Ok(value) = parse(slot.value_type, text) else {
            return;
        };
        let mut values = selected.values.clone();
        match value {
            Some(value) => values.0.insert(slot.name.clone(), value),
            None => values.0.remove(&slot.name),
        };
        if values == selected.values {
            return;
        }
        selected.values = values.clone();
        drop(execute_command(
            state,
            SceneCommand::SetComponentProperty {
                id: selected.object.clone(),
                class_name: AI_CONTROLLER_CLASS_NAME.into(),
                component_index: selected.component,
                prop_name: "values".into(),
                value: Box::new(values),
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{ValueType, parse, shown};
    use serde_json::json;

    #[core::prelude::v1::test]
    fn a_field_is_read_as_its_type_and_shown_as_it_was_typed() {
        let position = parse(ValueType::Position, " 1, 2.5,-3 ").unwrap();
        assert_eq!(position, Some(json!([1.0, 2.5, -3.0])));
        assert_eq!(shown(position.as_ref()), "1.0, 2.5, -3.0");
        assert_eq!(parse(ValueType::YesNo, "True"), Ok(Some(json!(true))));
        assert_eq!(parse(ValueType::Integer, "4"), Ok(Some(json!(4))));
        assert_eq!(parse(ValueType::Integer, "4."), Err(()));
        assert_eq!(parse(ValueType::Text, "  "), Ok(None));
        assert_eq!(shown(Some(&json!("guard"))), "guard");
    }
}
