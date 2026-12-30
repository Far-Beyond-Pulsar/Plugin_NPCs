//! Properties of the selected card or memory value.

mod cases;
mod network;
mod plan;
mod task;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_behavior::document::{
    Behavior, Condition, FilledBy, FromMemory, GraphKind, Input, Is, Meanwhile, NEAREST,
    NEAREST_WITHIN, Node, OnChange, Param, SENSES, TaskGraph, ValueType,
};
use npcs_behavior::edit;
use npcs_behavior::kinds::{self, GRAPH, Holds};
use npcs_behavior::score;
use npcs_component::watch::Act;
use rust_i18n::t;
use serde_json::{Value, json};
use ui::button::{Button, ButtonVariants as _};
use ui::dock::{Panel, PanelEvent};
use ui::input::{InputEvent, InputState, TextInput};
use ui::popup_menu::PopupMenuExt as _;
use ui::switch::Switch;
use ui::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use ui_common::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery};

use super::editor::{BehaviorEditor, Selected};
use super::library;
use super::memory::{TYPES, sense_title, type_title};
use super::view::watch;

type Write = Rc<dyn Fn(&mut BehaviorEditor, String, &mut Context<BehaviorEditor>)>;
type Choose = Rc<dyn Fn(&mut BehaviorEditor, &mut Context<BehaviorEditor>)>;
/// How a value of a card is written back.
type Set = Rc<dyn Fn(&mut Node, Option<Input>)>;

pub struct PropertiesPanel {
    editor: WeakEntity<BehaviorEditor>,
    focus: FocusHandle,
    /// Text fields and asset pickers by what they edit.
    fields: HashMap<String, Entity<InputState>>,
    assets: HashMap<String, Entity<AssetPicker>>,
    /// The editors of a graph node's inputs.
    pins: ui_common::PropertyStateManager,
    /// What the fields are of.
    of: Selected,
}

impl EventEmitter<PanelEvent> for PropertiesPanel {}

impl Focusable for PropertiesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for PropertiesPanel {
    fn panel_name(&self) -> &'static str {
        "behavior-properties"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        t!("Npcs.Behavior.Properties")
            .to_string()
            .into_any_element()
    }
}

fn section(title: String, cx: &App) -> Div {
    v_flex().w_full().gap_2().pt_3().child(
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(title),
    )
}

fn line(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .w(px(96.0))
                .flex_shrink_0()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().child(control))
}

/// What a text field says, as a value of a type.
fn typed(value_type: ValueType, text: &str) -> Option<Value> {
    let text = text.trim();
    match value_type {
        ValueType::Number => text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(|number| json!(number)),
        ValueType::Integer => text.parse::<i64>().ok().map(|number| json!(number)),
        ValueType::YesNo => Some(json!(text == "yes")),
        ValueType::Text => Some(json!(text)),
        ValueType::Object => None,
        ValueType::Position => {
            let parts: Vec<f64> = text
                .split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect();
            <[f64; 3]>::try_from(parts).ok().map(|at| json!(at))
        }
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => edit::number(number.as_f64().unwrap_or_default()),
        Value::Array(parts) => parts.iter().map(shown).collect::<Vec<_>>().join(", "),
        Value::Bool(yes) => if *yes { "yes" } else { "no" }.into(),
        Value::Null | Value::Object(_) => String::new(),
    }
}

/// A graph of another behavior, as a menu names it.
fn of_library(task: &TaskGraph, named: &str) -> String {
    let file = npcs_behavior::library::split(named).map_or(named, |(file, _)| file);
    let file = file.rsplit('/').next().unwrap_or(file);
    let file = file.trim_end_matches(".behavior");
    format!("{file}: {}", task.name)
}

impl PropertiesPanel {
    pub fn new(editor: WeakEntity<BehaviorEditor>, cx: &mut Context<Self>) -> Self {
        watch(&editor, cx);
        Self {
            editor,
            focus: cx.focus_handle(),
            fields: HashMap::new(),
            assets: HashMap::new(),
            pins: ui_common::PropertyStateManager::new(),
            of: Selected::Nothing,
        }
    }

    /// A text field; `write` gets what is typed as it is typed.
    fn text(
        &mut self,
        key: &str,
        now: &str,
        hint: &str,
        write: Write,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(field) = self.fields.get(key).cloned() {
            // What is being typed is not touched: "1." is on its way to "1.5".
            if !field.read(cx).focus_handle(cx).is_focused(window) && field.read(cx).text() != now {
                field.update(cx, |field, cx| field.set_value(now.to_owned(), window, cx));
            }
            return TextInput::new(&field).xsmall().into_any_element();
        }
        let hint = hint.to_owned();
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder(hint);
            field.set_value(now.to_owned(), window, cx);
            field
        });
        cx.subscribe_in(
            &field,
            window,
            move |this, field, event: &InputEvent, window, cx| {
                // A field that is set from the document says so too.
                if !matches!(event, InputEvent::Change)
                    || !field.read(cx).focus_handle(cx).is_focused(window)
                {
                    return;
                }
                let text = field.read(cx).text().to_string();
                if let Some(editor) = this.editor.upgrade() {
                    editor.update(cx, |editor, cx| write(editor, text, cx));
                }
            },
        )
        .detach();
        self.fields.insert(key.to_owned(), field.clone());
        TextInput::new(&field).xsmall().into_any_element()
    }

    /// A button that opens a list to choose from.
    fn menu(&self, id: String, now: String, options: Vec<(String, Choose)>) -> AnyElement {
        let editor = self.editor.clone();
        Button::new(SharedString::from(id))
            .xsmall()
            .outline()
            .label(now)
            .dropdown_caret(true)
            .popup_menu(move |mut menu, _, _| {
                for (label, choose) in &options {
                    let (editor, choose) = (editor.clone(), choose.clone());
                    menu = menu.menu_handler(label.clone(), move |_, cx| {
                        let _ = editor.update(cx, |editor, cx| choose(editor, cx));
                    });
                }
                menu
            })
            .into_any_element()
    }

    fn button(&self, id: String, icon: IconName, tip: String, act: Choose) -> Button {
        let editor = self.editor.clone();
        Button::new(SharedString::from(id))
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(tip)
            .on_click(move |_, _, cx| {
                let _ = editor.update(cx, |editor, cx| act(editor, cx));
            })
    }

    fn switch(
        &self,
        id: String,
        on: bool,
        set: impl Fn(&mut BehaviorEditor, bool, &mut Context<BehaviorEditor>) + 'static,
    ) -> Switch {
        let editor = self.editor.clone();
        Switch::new(SharedString::from(id))
            .checked(on)
            .on_click(move |on, _, cx| {
                let _ = editor.update(cx, |editor, cx| set(editor, *on, cx));
            })
    }

    /// Something of a card that is a memory value or a fixed one.
    #[expect(clippy::too_many_arguments)]
    fn input(
        &mut self,
        card: &str,
        field: &str,
        behavior: &Behavior,
        fits: &[ValueType],
        now: Option<&Input>,
        set: Set,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("{card}/{field}");
        let write = {
            let (card, field) = (card.to_owned(), field.to_owned());
            move |editor: &mut BehaviorEditor,
                  input: Option<Input>,
                  cx: &mut Context<BehaviorEditor>| {
                editor.edit_card("Edit node", &card, &field, cx, |node| set(node, input));
            }
        };
        let mut options: Vec<(String, Choose)> = Vec::new();
        for value in behavior
            .memory
            .iter()
            .filter(|value| fits.contains(&value.value_type))
        {
            let (write, id) = (write.clone(), value.id.clone());
            options.push((
                value.name.clone(),
                Rc::new(move |editor, cx| {
                    write(
                        editor,
                        Some(Input::Memory(FromMemory { memory: id.clone() })),
                        cx,
                    )
                }),
            ));
        }
        // An object is never fixed: a behavior is not of one level.
        let fixed: Vec<ValueType> = fits
            .iter()
            .copied()
            .filter(|fit| *fit != ValueType::Object)
            .collect();
        for &value_type in &fixed {
            let label = if fixed.len() == 1 {
                t!("Npcs.Behavior.Fixed").to_string()
            } else {
                t!("Npcs.Behavior.FixedOf", what = type_title(value_type)).to_string()
            };
            let write = write.clone();
            options.push((
                label,
                Rc::new(move |editor, cx| {
                    write(editor, Some(Input::Fixed(kinds::blank(value_type))), cx)
                }),
            ));
        }
        if options.is_empty() {
            let text = t!(
                "Npcs.Behavior.NothingFits",
                what = fits
                    .iter()
                    .map(|fit| type_title(*fit))
                    .collect::<Vec<_>>()
                    .join(" / ")
            );
            return div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(text.to_string())
                .into_any_element();
        }
        let held = match now {
            Some(Input::Fixed(value)) if !value.is_null() => value,
            _ => {
                let label = now
                    .filter(|now| matches!(now, Input::Memory(_)))
                    .map_or_else(
                        || t!("Npcs.Behavior.Choose").to_string(),
                        |now| edit::input_text(behavior, now),
                    );
                return self.menu(key, label, options);
            }
        };
        let value_type = match held {
            Value::Bool(_) => ValueType::YesNo,
            Value::String(_) => ValueType::Text,
            Value::Array(_) => ValueType::Position,
            _ if fits.contains(&ValueType::Number) => ValueType::Number,
            _ => ValueType::Integer,
        };
        let control = if value_type == ValueType::YesNo {
            let write = write.clone();
            self.switch(
                format!("{key}/yes"),
                held == &json!(true),
                move |editor, on, cx| write(editor, Some(Input::Fixed(json!(on))), cx),
            )
            .into_any_element()
        } else {
            let write = write.clone();
            let write: Write = Rc::new(move |editor, text, cx| {
                if let Some(value) = typed(value_type, &text) {
                    write(editor, Some(Input::Fixed(value)), cx);
                }
            });
            self.text(
                &format!("{key}/{value_type:?}"),
                &shown(held),
                "",
                write,
                window,
                cx,
            )
        };
        h_flex()
            .gap_1()
            .child(div().flex_1().min_w_0().child(control))
            .child(self.menu(key, String::new(), options))
            .into_any_element()
    }

    fn asset(
        &mut self,
        card: &str,
        field: &'static str,
        ending: &str,
        now: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("{card}/{field}");
        let picker = if let Some(picker) = self
            .assets
            .get(&key)
            .filter(|picker| picker.read(cx).selected_path() == now)
        {
            picker.clone()
        } else {
            let root = engine_state::get_project_path().map(std::path::PathBuf::from);
            let picker = cx.new(|cx| {
                AssetPicker::new(
                    now,
                    Vec::new(),
                    root,
                    vec![AssetQuery::extension(ending)],
                    window,
                    cx,
                )
            });
            let card = card.to_owned();
            cx.subscribe(&picker, move |this, picker, _: &AssetPickedEvent, cx| {
                let path = picker.read(cx).selected_path().replace('\\', "/");
                let _ = this.editor.update(cx, |editor, cx| {
                    editor.edit_card("Edit node", &card, field, cx, |node| {
                        drop(
                            node.settings
                                .insert(field.into(), Input::Fixed(json!(path))),
                        )
                    });
                });
            })
            .detach();
            self.assets.insert(key.clone(), picker.clone());
            picker
        };
        let name = now
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .map_or_else(|| t!("Npcs.Behavior.Choose").to_string(), str::to_owned);
        let button = Button::new(SharedString::from(format!("{key}/button")))
            .xsmall()
            .outline();
        AssetPicker::control(
            picker,
            SharedString::from(key),
            Corner::TopLeft,
            button,
            name,
        )
        .into_any_element()
    }

    // ── A card ──────────────────────────────────────────────────────────

    fn card(
        &mut self,
        id: &str,
        behavior: &Behavior,
        problems: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = &behavior.nodes[id];
        let kind = kinds::kind(&node.kind);
        let part = network::Part::of(behavior, id);
        let theme = cx.theme().clone();
        let name: Write = {
            let id = id.to_owned();
            Rc::new(move |editor, text, cx| {
                editor.edit_card("Rename", &id, "name", cx, |node| {
                    node.name = text.trim().to_owned()
                })
            })
        };
        let title = super::kind_shown(behavior, node);
        let mut panel = v_flex()
            .w_full()
            .gap_2()
            .child(self.text(&format!("{id}/name"), &node.name, &title, name, window, cx))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(kind.map_or(title, |kind| kind.help.to_owned())),
            )
            .children(problems.iter().map(|problem| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(problem.clone())
            }));

        // What it does.
        let mut settings = section(t!("Npcs.Behavior.Settings").to_string(), cx);
        let mut any = false;
        for field in kind.into_iter().flat_map(|kind| kind.fields) {
            any = true;
            let now = node.settings.get(field.id);
            let set: Set = Rc::new(move |node, input| match input {
                Some(input) => drop(node.settings.insert(field.id.into(), input)),
                None => drop(node.settings.remove(field.id)),
            });
            let text = |input: Option<&Input>| {
                if let Some(Input::Fixed(Value::String(text))) = input {
                    text.clone()
                } else {
                    String::new()
                }
            };
            let control = match field.holds {
                Holds::Any(fits) => self.input(id, field.id, behavior, fits, now, set, window, cx),
                Holds::Choice(choices) => {
                    let options = choices
                        .iter()
                        .map(|&choice| {
                            (
                                choice.to_owned(),
                                self.on_card(id, field.id, move |node| {
                                    set_text(node, field.id, choice)
                                }),
                            )
                        })
                        .collect();
                    // A file may leave it out.
                    let now = match now {
                        Some(now) => text(Some(now)),
                        None => serde_json::from_str(field.default).unwrap_or_default(),
                    };
                    self.menu(format!("{id}/{}", field.id), now, options)
                }
                Holds::Memory => {
                    let options = behavior.memory.iter().map(|value| {
                        let memory = value.id.clone();
                        (
                            value.name.clone(),
                            self.on_card(id, field.id, move |node| {
                                set_text(node, field.id, &memory)
                            }),
                        )
                    });
                    let options = options.collect();
                    let held = text(now);
                    let label = if held.is_empty() {
                        t!("Npcs.Behavior.Choose").to_string()
                    } else {
                        edit::memory_name(behavior, &held)
                    };
                    self.menu(format!("{id}/{}", field.id), label, options)
                }
                Holds::Asset(ending) => self.asset(id, field.id, ending, &text(now), window, cx),
            };
            settings = settings.child(line(field.title, control, cx));
        }
        let library = library::current();
        if let Some(task) = node
            .task
            .as_deref()
            .and_then(|task| library.task(behavior, task))
            .filter(|_| node.kind == GRAPH)
        {
            any |= !task.params.is_empty();
            for (label, control) in self.params(
                id,
                "params",
                behavior,
                &task.params,
                &node.params,
                |node| Some(&mut node.params),
                window,
                cx,
            ) {
                settings = settings.child(line(label, control, cx));
            }
        }
        panel = panel.when(any, |panel| panel.child(settings));
        if node.kind == kinds::USE {
            panel = panel.child(self.stands_for(id, node, behavior, window, cx));
        }
        if node.kind == kinds::NETWORK
            && let Some(editor) = self.editor.upgrade()
        {
            panel = panel.children(self.try_network(id, &editor, window, cx));
        }
        if node.kind == kinds::COMPOUND {
            panel = panel.child(self.task_params(id, node, window, cx));
        }

        if node.kind == kinds::PLAN {
            panel = panel.child(self.goals(id, node, behavior, window, cx));
            if let Some(editor) = self.editor.upgrade() {
                panel = panel.children(plan::leads(id, &editor, cx));
                panel = panel.children(self.try_it(id, &editor, window, cx));
            }
        }
        if part.runs() {
            panel = panel.child(self.breakpoint(id, cx));
        }
        if is_scored(behavior, id) {
            panel = panel.child(self.score(id, node, behavior, window, cx));
        }
        if plan::is_action(behavior, id) {
            panel = panel.child(self.action(id, node, behavior, window, cx));
        }
        if part == network::Part::Step {
            let title = t!("Npcs.Behavior.Plan.Effects").to_string();
            let effects = section(title, cx);
            panel = panel.child(self.effects(effects, id, node, behavior, true, window, cx));
        }
        // What a card cannot have is shown where a file gives it some, so that
        // it can be taken away.
        if part.has_conditions() || !node.conditions.is_empty() {
            panel = panel.child(self.conditions(id, node, behavior, part, window, cx));
        }
        if part.runs() || !node.limits.is_none() {
            panel = panel.child(self.limits(id, node, behavior, part, window, cx));
        }
        if part.runs() || !node.meanwhile.is_empty() {
            panel = panel.children(self.meanwhile(id, node, behavior, window, cx));
        }
        panel.into_any_element()
    }

    /// The switch that holds a watched NPC before this card.
    fn breakpoint(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let on = self
            .editor
            .upgrade()
            .is_some_and(|editor| editor.read(cx).breakpoints.contains(id));
        let card = id.to_owned();
        let switch = self.switch(format!("{id}/break"), on, move |editor, _, cx| {
            editor.toggle_breakpoint(&card, cx)
        });
        line(t!("Npcs.Behavior.Debug.Breakpoint").to_string(), switch, cx)
    }

    /// What a card under a Best Score is worth.
    fn score(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let set: Set = Rc::new(|node, input| match input {
            Some(value) => node.score.get_or_insert_default().value = value,
            None => node.score = None,
        });
        let now = node.score.as_ref().map(|score| &score.value);
        let fits = [ValueType::Number, ValueType::Integer, ValueType::YesNo];
        let value = self.input(id, "score", behavior, &fits, now, set, window, cx);
        let mut panel = section(t!("Npcs.Behavior.Score").to_string(), cx).child(value);
        if let Some(score) = &node.score {
            let card = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                // Half typed is no curve yet, and leaves the one there is.
                if let Some(curve) = score::parse(&text) {
                    editor.edit_card("Edit curve", &card, "curve", cx, |node| {
                        if let Some(score) = &mut node.score {
                            score.curve = curve;
                        }
                    });
                }
            });
            let hint = t!("Npcs.Behavior.CurveHint").to_string();
            let curve = self.text(
                &format!("{id}/curve"),
                &score::text(&score.curve),
                &hint,
                write,
                window,
                cx,
            );
            panel = panel.child(line(t!("Npcs.Behavior.Curve").to_string(), curve, cx));
        }
        panel.into_any_element()
    }

    /// An edit of a card, for a menu or a button.
    fn on_card(&self, card: &str, field: &str, change: impl Fn(&mut Node) + 'static) -> Choose {
        let (card, field) = (card.to_owned(), field.to_owned());
        Rc::new(move |editor, cx| {
            editor.edit_card("Edit node", &card, &field, cx, |node| change(node))
        })
    }

    /// The file of the behavior being edited, as cards name files.
    fn own(&self, cx: &App) -> String {
        let editor = self.editor.upgrade();
        editor.map_or_else(String::new, |editor| editor.read(cx).own())
    }

    /// The parameters a card gives a task graph or a Task.
    #[expect(clippy::too_many_arguments)]
    fn params(
        &mut self,
        card: &str,
        field: &str,
        behavior: &Behavior,
        wanted: &[Param],
        given: &BTreeMap<String, Input>,
        params: impl Fn(&mut Node) -> Option<&mut BTreeMap<String, Input>> + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(String, AnyElement)> {
        let mut rows = Vec::new();
        for param in wanted {
            let (params, id) = (params.clone(), param.id.clone());
            let set: Set = Rc::new(move |node, input| {
                let Some(params) = params(node) else { return };
                match input {
                    Some(input) => drop(params.insert(id.clone(), input)),
                    None => drop(params.remove(&id)),
                }
            });
            let now = given
                .get(&param.id)
                .cloned()
                .or_else(|| param.default.clone().map(Input::Fixed));
            let control = self.input(
                card,
                &format!("{field}/{}", param.id),
                behavior,
                &[param.value_type],
                now.as_ref(),
                set,
                window,
                cx,
            );
            rows.push((param.name.clone(), control));
        }
        rows
    }

    fn conditions(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        part: network::Part,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let library = library::current();
        let own = self.own(cx);
        let theme = cx.theme().clone();
        let mut panel = section(t!("Npcs.Behavior.RunsOnlyIf").to_string(), cx);
        for (index, condition) in node.conditions.iter().enumerate() {
            let field = format!("conditions/{index}");
            let change = |this: &Self, change: Rc<dyn Fn(&mut Condition)>| {
                this.on_card(id, &field, move |node| {
                    if let Some(condition) = node.conditions.get_mut(index) {
                        change(condition);
                    }
                })
            };
            let mut subjects: Vec<(String, Choose)> = Vec::new();
            for value in &behavior.memory {
                let memory = value.id.clone();
                let pick = Rc::new(move |condition: &mut Condition| {
                    (condition.value, condition.graph) = (Some(memory.clone()), None)
                });
                subjects.push((value.name.clone(), change(self, pick)));
            }
            for task in behavior
                .tasks
                .iter()
                .filter(|task| task.kind == GraphKind::Condition)
            {
                let graph = task.id.clone();
                let pick = Rc::new(move |condition: &mut Condition| {
                    (condition.value, condition.graph) = (None, Some(graph.clone()))
                });
                subjects.push((task.name.clone(), change(self, pick)));
            }
            for (named, task) in library.others(&own) {
                if task.kind != GraphKind::Condition {
                    continue;
                }
                let label = of_library(task, &named);
                let pick = Rc::new(move |condition: &mut Condition| {
                    (condition.value, condition.graph) = (None, Some(named.clone()))
                });
                subjects.push((label, change(self, pick)));
            }
            let value = condition
                .value
                .as_deref()
                .and_then(|value| behavior.memory.iter().find(|memory| memory.id == value));
            let subject = match (&condition.graph, value) {
                (Some(_), _) => edit::condition_text(behavior, condition),
                (None, Some(value)) => value.name.clone(),
                (None, None) => t!("Npcs.Behavior.Choose").to_string(),
            };
            let remove = self.on_card(id, &field, move |node| drop(node.conditions.remove(index)));
            let mut row = v_flex()
                .w_full()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.muted.opacity(0.4))
                .child(
                    h_flex()
                        .justify_between()
                        .child(self.menu(format!("{id}/{field}/subject"), subject, subjects))
                        .child(self.button(
                            format!("{id}/{field}/remove"),
                            IconName::Trash,
                            t!("Npcs.Behavior.Remove").to_string(),
                            remove,
                        )),
                );
            if condition.graph.is_none() {
                let value_type = value.map(|value| value.value_type);
                let ordered = matches!(value_type, Some(ValueType::Number | ValueType::Integer));
                let tests = [
                    Is::Set,
                    Is::NotSet,
                    Is::Equal,
                    Is::NotEqual,
                    Is::More,
                    Is::Less,
                ];
                let tests = tests
                    .into_iter()
                    .filter(|is| ordered || !matches!(is, Is::More | Is::Less));
                let tests = tests
                    .map(|is| {
                        (
                            is_title(is),
                            change(self, Rc::new(move |condition| condition.is = is)),
                        )
                    })
                    .collect();
                row =
                    row.child(self.menu(format!("{id}/{field}/is"), is_title(condition.is), tests));
                if let Some(value_type) =
                    value_type.filter(|_| !matches!(condition.is, Is::Set | Is::NotSet))
                {
                    let set: Set = Rc::new(move |node, input| {
                        if let Some(condition) = node.conditions.get_mut(index) {
                            condition.than = input;
                        }
                    });
                    row = row.child(self.input(
                        id,
                        &format!("{field}/than"),
                        behavior,
                        &[value_type],
                        condition.than.as_ref(),
                        set,
                        window,
                        cx,
                    ));
                }
            } else if let Some(task) = condition
                .graph
                .as_deref()
                .and_then(|graph| library.task(behavior, graph))
            {
                let params = params_of(move |node| {
                    node.conditions
                        .get_mut(index)
                        .map(|condition| &mut condition.params)
                });
                for (label, control) in self.params(
                    id,
                    &format!("{field}/params"),
                    behavior,
                    &task.params,
                    &condition.params,
                    params,
                    window,
                    cx,
                ) {
                    row = row.child(line(label, control, cx));
                }
            }
            // A graph is asked when the card is reached, and not after. Inside a
            // Task Network the planner watches what it needs.
            let watched = !part.is_planned() || condition.on_change != OnChange::Nothing;
            if condition.graph.is_none() && watched {
                let changes = [
                    OnChange::Nothing,
                    OnChange::Stop,
                    OnChange::TakeOver,
                    OnChange::Both,
                ];
                let changes = changes.map(|on| {
                    (
                        on_change_title(on),
                        change(
                            self,
                            Rc::new(move |condition: &mut Condition| condition.on_change = on),
                        ),
                    )
                });
                let menu = self.menu(
                    format!("{id}/{field}/change"),
                    on_change_title(condition.on_change),
                    changes.into(),
                );
                row = row.child(line(
                    t!("Npcs.Behavior.WhenItChanges").to_string(),
                    menu,
                    cx,
                ));
            }
            panel = panel.child(row);
        }
        let first = behavior.memory.first().map(|value| value.id.clone());
        let add = self.on_card(id, "conditions/add", move |node| {
            node.conditions.push(Condition {
                value: first.clone(),
                ..Condition::default()
            })
        });
        panel
            .child(self.add(
                format!("{id}/conditions/add"),
                t!("Npcs.Behavior.AddCondition").to_string(),
                add,
            ))
            .into_any_element()
    }

    fn add(&self, id: String, label: String, act: Choose) -> Div {
        let editor = self.editor.clone();
        h_flex().child(
            Button::new(SharedString::from(id))
                .ghost()
                .xsmall()
                .icon(IconName::Plus)
                .label(label)
                .on_click(move |_, _, cx| {
                    let _ = editor.update(cx, |editor, cx| act(editor, cx));
                }),
        )
    }

    fn limits(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        part: network::Part,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let limits = &node.limits;
        let mut panel = section(t!("Npcs.Behavior.Limits").to_string(), cx);
        let none = t!("Npcs.Behavior.None").to_string();
        let by_weight = behavior.nodes.values().any(|parent| {
            parent.kind == "pick_one" && parent.children.iter().any(|child| child == id)
        });
        type Put = fn(&mut Node, Option<f64>);
        let mut numbers: Vec<(&str, String, Option<f64>, Put)> = vec![
            (
                "cooldown",
                t!("Npcs.Behavior.Cooldown").to_string(),
                limits.cooldown,
                |node, value| node.limits.cooldown = value,
            ),
            (
                "time_limit",
                t!("Npcs.Behavior.TimeLimit").to_string(),
                limits.time_limit,
                |node, value| node.limits.time_limit = value,
            ),
            (
                "repeat",
                t!("Npcs.Behavior.Repeat").to_string(),
                limits.repeat.map(f64::from),
                |node, value| node.limits.repeat = value.map(|times| times as u32),
            ),
        ];
        if by_weight {
            numbers.push((
                "weight",
                t!("Npcs.Behavior.Weight").to_string(),
                node.weight,
                |node, value| node.weight = value,
            ));
        }
        // The planner decides what the end of a step means.
        let planned = part.is_planned();
        numbers.retain(|(field, _, now, _)| !planned || *field != "repeat" || now.is_some());
        for (field, label, now, put) in numbers {
            let card = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                let value = text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|value| value.is_finite() && *value >= 0.0);
                if value.is_some() || text.trim().is_empty() {
                    editor.edit_card("Edit limits", &card, field, cx, |node| put(node, value));
                }
            });
            let now = now.map(edit::number).unwrap_or_default();
            let control = self.text(&format!("{id}/{field}"), &now, &none, write, window, cx);
            panel = panel.child(line(label, control, cx));
        }
        type Turn = fn(&mut Node, bool);
        let switches: [(&str, String, bool, Turn); 2] = [
            (
                "invert",
                t!("Npcs.Behavior.Invert").to_string(),
                limits.invert,
                |node, on| node.limits.invert = on,
            ),
            (
                "ignore_failure",
                t!("Npcs.Behavior.IgnoreFailure").to_string(),
                limits.ignore_failure,
                |node, on| node.limits.ignore_failure = on,
            ),
        ];
        for (field, label, on, turn) in switches {
            if planned && !on {
                continue;
            }
            let card = id.to_owned();
            let switch = self.switch(format!("{id}/{field}"), on, move |editor, on, cx| {
                editor.edit_card("Edit limits", &card, field, cx, |node| turn(node, on))
            });
            panel = panel.child(line(label, switch, cx));
        }
        panel.into_any_element()
    }

    /// Task graphs run beside the card; nothing where there is none to run.
    fn meanwhile(
        &mut self,
        id: &str,
        node: &Node,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let library = library::current();
        let own = self.own(cx);
        let mine = behavior.tasks.iter();
        let mine = mine.map(|task| (task.id.clone(), task.name.clone(), task.kind));
        let theirs = library.others(&own);
        let theirs = theirs.map(|(id, task)| {
            let name = of_library(task, &id);
            (id, name, task.kind)
        });
        let tasks: Vec<(String, String, GraphKind)> = mine
            .chain(theirs)
            .filter(|(.., kind)| *kind == GraphKind::Task)
            .collect();
        if tasks.is_empty() && node.meanwhile.is_empty() {
            return None;
        }
        let mut panel = section(t!("Npcs.Behavior.Meanwhile").to_string(), cx);
        for (index, beside) in node.meanwhile.iter().enumerate() {
            let field = format!("meanwhile/{index}");
            let options = tasks.iter().map(|(task, name, _)| {
                let to = task.clone();
                let choose = self.on_card(id, &field, move |node| {
                    if let Some(beside) = node.meanwhile.get_mut(index) {
                        beside.task = to.clone();
                    }
                });
                (name.clone(), choose)
            });
            let options = options.collect();
            let task = library.task(behavior, &beside.task);
            let label = task.map_or_else(
                || t!("Npcs.Behavior.Choose").to_string(),
                |task| task.name.clone(),
            );
            let remove = self.on_card(id, &field, move |node| drop(node.meanwhile.remove(index)));
            let card = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                if let Some(seconds) = text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|seconds| *seconds > 0.0 && seconds.is_finite())
                {
                    editor.edit_card("Edit node", &card, "every", cx, |node| {
                        if let Some(beside) = node.meanwhile.get_mut(index) {
                            beside.every = seconds;
                        }
                    });
                }
            });
            let every = self.text(
                &format!("{id}/{field}/every"),
                &edit::number(beside.every),
                "",
                write,
                window,
                cx,
            );
            panel = panel
                .child(
                    h_flex()
                        .justify_between()
                        .child(self.menu(format!("{id}/{field}/task"), label, options))
                        .child(self.button(
                            format!("{id}/{field}/remove"),
                            IconName::Trash,
                            t!("Npcs.Behavior.Remove").to_string(),
                            remove,
                        )),
                )
                .child(line(t!("Npcs.Behavior.Every").to_string(), every, cx));
            if let Some(task) = task {
                let params = params_of(move |node| {
                    node.meanwhile
                        .get_mut(index)
                        .map(|beside| &mut beside.params)
                });
                for (label, control) in self.params(
                    id,
                    &format!("{field}/params"),
                    behavior,
                    &task.params,
                    &beside.params,
                    params,
                    window,
                    cx,
                ) {
                    panel = panel.child(line(label, control, cx));
                }
            }
        }
        if let Some(first) = tasks.first().map(|(id, ..)| id.clone()) {
            let new = move |node: &mut Node| {
                node.meanwhile.push(Meanwhile {
                    task: first.clone(),
                    params: Default::default(),
                    every: 0.5,
                    extra: Default::default(),
                })
            };
            let add = self.on_card(id, "meanwhile/add", new);
            panel = panel.child(self.add(
                format!("{id}/meanwhile/add"),
                t!("Npcs.Behavior.AddMeanwhile").to_string(),
                add,
            ));
        }
        Some(panel.into_any_element())
    }

    // ── A memory value ──────────────────────────────────────────────────

    fn memory(
        &mut self,
        id: &str,
        behavior: &Behavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(value) = behavior.memory.iter().find(|value| value.id == id) else {
            return div().into_any_element();
        };
        let key = |field: &str| format!("{id}/{field}");
        let owned = id.to_owned();
        let name: Write = Rc::new(move |editor, text, cx| {
            editor.edit_memory("Rename", &owned, "name", cx, |value| {
                value.name = text.trim().to_owned()
            })
        });
        // Held at a breakpoint, what it remembers can be changed.
        let held_now = self.editor.upgrade().and_then(|editor| {
            let editor = editor.read(cx);
            editor.held_card()?;
            editor.remembered(id).map(str::to_owned)
        });
        let held_now = held_now.map(|now| {
            let value = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                let value = value.clone();
                editor.act(Act::Set { value, text }, cx)
            });
            let control = self.text(&key("held"), &now, "", write, window, cx);
            line(t!("Npcs.Behavior.Debug.Now").to_string(), control, cx)
        });
        let name = self.text(&key("name"), &value.name, "", name, window, cx);
        let types = TYPES.map(|value_type| {
            let id = id.to_owned();
            let choose: Choose = Rc::new(move |editor, cx| {
                editor.edit_memory("Change type", &id, "type", cx, |value| {
                    (value.value_type, value.default) = (value_type, None);
                    value.filled_by = value
                        .filled_by
                        .take()
                        .filter(|_| value_type.can_be_sensed());
                })
            });
            (type_title(value_type), choose)
        });
        let types = self.menu(key("type"), type_title(value.value_type), types.into());
        let owned = id.to_owned();
        let per_npc = self.switch(key("per_npc"), value.per_npc, move |editor, on, cx| {
            editor.edit_memory("Edit memory value", &owned, "per_npc", cx, |value| {
                value.per_npc = on
            })
        });
        let mut panel = v_flex()
            .w_full()
            .gap_2()
            .child(line(t!("Npcs.Behavior.Name").to_string(), name, cx))
            .child(line(t!("Npcs.Behavior.Holds").to_string(), types, cx));
        if value.value_type.can_be_sensed() {
            let mut senses: Vec<(String, Choose)> = Vec::new();
            for sense in std::iter::once(None).chain(SENSES.map(Some)) {
                let id = id.to_owned();
                let title = sense.map_or_else(|| t!("Npcs.Behavior.None").to_string(), sense_title);
                let choose: Choose = Rc::new(move |editor, cx| {
                    editor.edit_memory("Change what fills it", &id, "filled_by", cx, |value| {
                        value.filled_by = sense.map(|sense| FilledBy {
                            sense: sense.into(),
                            ..FilledBy::default()
                        });
                    });
                });
                senses.push((title, choose));
            }
            let now = value.filled_by.as_ref().map_or_else(
                || t!("Npcs.Behavior.None").to_string(),
                |by| sense_title(&by.sense),
            );
            panel = panel.child(line(
                t!("Npcs.Behavior.FilledBy").to_string(),
                self.menu(key("filled_by"), now, senses),
                cx,
            ));
        }
        if let Some(by) = value.filled_by.as_ref().filter(|by| by.sense == NEAREST) {
            let owned = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                let class = Some(text.trim().to_owned()).filter(|class| !class.is_empty());
                editor.edit_memory("Edit what it looks for", &owned, "class", cx, |value| {
                    if let Some(by) = &mut value.filled_by {
                        by.class = class;
                    }
                })
            });
            let class = self.text(
                &format!("{id}/class"),
                by.class.as_deref().unwrap_or_default(),
                "PatrolRouteComponent",
                write,
                window,
                cx,
            );
            panel = panel.child(line(t!("Npcs.Behavior.NearestOf").to_string(), class, cx));
            let owned = id.to_owned();
            let write: Write = Rc::new(move |editor, text, cx| {
                let within = text.trim().parse::<f64>().ok().filter(|&n| n > 0.0);
                if within.is_some() || text.trim().is_empty() {
                    editor.edit_memory("Edit how far it looks", &owned, "within", cx, |value| {
                        if let Some(by) = &mut value.filled_by {
                            by.within = within;
                        }
                    })
                }
            });
            let now = edit::number(by.within.unwrap_or(NEAREST_WITHIN));
            let within = self.text(&format!("{id}/within"), &now, "", write, window, cx);
            panel = panel.child(line(
                t!("Npcs.Behavior.WithinMetres").to_string(),
                within,
                cx,
            ));
        }
        if value.value_type != ValueType::Object && value.filled_by.is_none() {
            let (owned, value_type) = (id.to_owned(), value.value_type);
            let write: Write = Rc::new(move |editor, text, cx| {
                let new = typed(value_type, &text);
                if new.is_some() || text.trim().is_empty() {
                    let new = new.filter(|_| !text.trim().is_empty());
                    editor.edit_memory("Edit memory value", &owned, "default", cx, |value| {
                        value.default = new
                    });
                }
            });
            let hint = if value.value_type == ValueType::Position {
                "0, 0, 0"
            } else {
                ""
            };
            let now = value.default.as_ref().map(shown).unwrap_or_default();
            let begins = self.text(
                &format!("{id}/default/{value_type:?}"),
                &now,
                hint,
                write,
                window,
                cx,
            );
            panel = panel.child(line(t!("Npcs.Behavior.BeginsAs").to_string(), begins, cx));
        }
        let owned = id.to_owned();
        let remove: Choose = Rc::new(move |editor, cx| {
            let id = owned.clone();
            editor.edit("Remove memory value", None, cx, move |behavior| {
                behavior.memory.retain(|value| value.id != id)
            });
        });
        if value.filled_by.is_none() && !value.per_npc {
            let owned = id.to_owned();
            let outside = self.switch(key("outside"), value.from_outside, move |editor, on, cx| {
                editor.edit_memory("Edit memory value", &owned, "outside", cx, |value| {
                    value.from_outside = on
                })
            });
            let label = t!("Npcs.Behavior.FromOutside").to_string();
            panel = panel.child(line(label, outside, cx));
        }
        panel
            .children(held_now)
            .child(line(t!("Npcs.Behavior.OnEachNpc").to_string(), per_npc, cx))
            .child(
                h_flex().pt_2().child(
                    self.button(
                        key("remove"),
                        IconName::Trash,
                        t!("Npcs.Behavior.Remove").to_string(),
                        remove,
                    )
                    .label(t!("Npcs.Behavior.Remove").to_string()),
                ),
            )
            .into_any_element()
    }
}

/// Says that what `find` returns is of the node it is given.
fn params_of<F: Fn(&mut Node) -> Option<&mut BTreeMap<String, Input>> + Clone + 'static>(
    find: F,
) -> F {
    find
}

/// Whether a Best Score card leads to the card `id`.
fn is_scored(behavior: &Behavior, id: &str) -> bool {
    behavior
        .nodes
        .values()
        .any(|node| node.kind == kinds::BEST_SCORE && node.children.iter().any(|child| child == id))
}

fn set_text(node: &mut Node, field: &str, text: &str) {
    node.settings
        .insert(field.to_owned(), Input::Fixed(json!(text)));
}

fn is_title(is: Is) -> String {
    let key = match is {
        Is::Set => "Npcs.Behavior.Is.Set",
        Is::NotSet => "Npcs.Behavior.Is.NotSet",
        Is::Equal => "Npcs.Behavior.Is.Equal",
        Is::NotEqual => "Npcs.Behavior.Is.NotEqual",
        Is::More => "Npcs.Behavior.Is.More",
        Is::Less => "Npcs.Behavior.Is.Less",
    };
    t!(key).to_string()
}

fn on_change_title(on: OnChange) -> String {
    let key = match on {
        OnChange::Nothing => "Npcs.Behavior.OnChange.Nothing",
        OnChange::Stop => "Npcs.Behavior.OnChange.Stop",
        OnChange::TakeOver => "Npcs.Behavior.OnChange.TakeOver",
        OnChange::Both => "Npcs.Behavior.OnChange.Both",
    };
    t!(key).to_string()
}

impl Render for PropertiesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        let (selected, behavior, problems) = {
            let editor = editor.read(cx);
            let card = if let Selected::Card(card) = &editor.selected {
                Some(card)
            } else {
                None
            };
            let problems = editor
                .problems
                .iter()
                .filter(|problem| problem.node.is_some() && problem.node.as_ref() == card);
            let graphs = editor
                .graph_problems
                .iter()
                .filter(|problem| match &editor.selected {
                    Selected::Task(task) => *task == problem.task,
                    Selected::Step { task, node } => {
                        *task == problem.task && problem.node.as_ref() == Some(node)
                    }
                    _ => false,
                });
            let problems = problems
                .map(|problem| problem.message.clone())
                .chain(graphs.map(|problem| problem.message.clone()));
            (
                editor.selected.clone(),
                editor.behavior.clone(),
                problems.collect::<Vec<_>>(),
            )
        };
        if self.of != selected {
            self.of = selected.clone();
            self.fields.clear();
            self.assets.clear();
            self.pins.clear();
        }
        let content = match &selected {
            Selected::Nothing => v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Npcs.Behavior.SelectSomething").to_string()),
                )
                .child(self.tests(&behavior, &editor, window, cx))
                .into_any_element(),
            Selected::Card(id) => {
                let behavior = edit::in_scope(&behavior, id);
                self.card(id, &behavior, &problems, window, cx)
            }
            Selected::Memory(id) => self.memory(id, &behavior, window, cx),
            Selected::Task(id) => self.task(id, &behavior, &problems, window, cx),
            Selected::Step { node, .. } => self.step(node, &editor, &problems, window, cx),
        };
        div()
            .id("behavior-properties")
            .size_full()
            .p_3()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .child(content)
            .into_any_element()
    }
}
