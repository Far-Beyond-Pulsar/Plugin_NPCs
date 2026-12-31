//! The editor of the project's navigation types (`Navigation.navtypes`): the
//! bodies that walk, each drawn to scale, and the kinds of ground.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_behavior::edit;
use npcs_component::types::{BodyType, GroundType, InWater, NavTypes};
use plugin_editor_api::{
    DocumentId, EditsAsset, History, OpenAsset, OpenAssetState, SharedHistory, UndoEntry,
    UndoService, track_asset,
};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use ui::dock::{Panel, PanelEvent};
use ui::input::{InputEvent, InputState, TextInput};
use ui::{
    ActiveTheme as _, Colorize as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};

/// How water is drawn that is swum.
pub const DEEP_WATER: &str = "#22d3ee";
/// Kinds of ground a navmesh can tell apart.
pub(crate) const MOST_GROUNDS: usize = 253;

#[derive(Clone)]
pub struct Step {
    /// Edits of one field in a row are one step.
    of: String,
    before: Arc<NavTypes>,
    after: Arc<NavTypes>,
}

impl UndoEntry for Step {
    fn label(&self) -> String {
        t!("Npcs.Types.Edit").to_string()
    }

    fn merge(&mut self, next: &Self) -> bool {
        let same = self.of == next.of && !self.of.is_empty();
        if same {
            self.after = next.after.clone();
        }
        same
    }
}

/// A number of a body: its title, and where it is.
type Number = (&'static str, fn(&mut BodyType) -> &mut f32);

const NUMBERS: [Number; 4] = [
    ("Npcs.Types.Radius", |body| &mut body.radius),
    ("Npcs.Types.Height", |body| &mut body.height),
    ("Npcs.Types.Step", |body| &mut body.step),
    ("Npcs.Types.Slope", |body| &mut body.slope),
];

/// What a body does in deep water: its title, and what that means.
const IN_WATER: [(InWater, &str, &str); 3] = [
    (InWater::Swims, "Npcs.Types.Swims", "Npcs.Types.SwimsHelp"),
    (
        InWater::StaysOut,
        "Npcs.Types.StaysOut",
        "Npcs.Types.StaysOutHelp",
    ),
    (InWater::Walks, "Npcs.Types.Walks", "Npcs.Types.WalksHelp"),
];

type Write = fn(&mut NavTypes, usize, &str);

pub struct TypesEditor {
    file: PathBuf,
    types: Arc<NavTypes>,
    /// Why the file could not be read. It is not written over.
    broken: Option<String>,
    failed: Option<String>,
    history: SharedHistory<Step>,
    fields: HashMap<String, Entity<InputState>>,
    colors: HashMap<usize, Entity<ColorPickerState>>,
    focus: FocusHandle,
}

impl EventEmitter<PanelEvent> for TypesEditor {}

/// How the asset tools read and replace the open file.
impl EditsAsset for TypesEditor {
    fn asset_path(&self) -> Option<&Path> {
        Some(&self.file)
    }

    fn asset_state(&self, _: &App) -> OpenAssetState {
        if let Some(why) = &self.broken {
            return OpenAssetState::Unreadable(why.clone());
        }
        OpenAssetState::Ready {
            text: self.types.to_text(),
            saved: !plugin_editor_api::undo::lock(&self.history).is_dirty(),
            save_failed: self.failed.clone(),
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let types = NavTypes::parse(text)?;
        self.edit(String::new(), cx, |held| *held = types);
        self.save(cx);
        Ok(())
    }
}

impl Focusable for TypesEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for TypesEditor {
    fn panel_name(&self) -> &'static str {
        "Navigation Types"
    }

    fn panel_file_path(&self, _: &App) -> Option<PathBuf> {
        Some(self.file.clone())
    }

    fn tab_unsaved(&self, _: &App) -> bool {
        plugin_editor_api::undo::lock(&self.history).is_dirty()
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        div()
            .text_sm()
            .child(t!("Npcs.Types.Title").to_string())
            .into_any_element()
    }
}

/// `text` as a number of metres, degrees or cost.
fn number(text: &str) -> Option<f32> {
    let number = text.trim().parse::<f32>().ok()?;
    (number.is_finite() && number >= 0.0).then_some(number)
}

/// A name that `held` does not have.
fn fresh(prefix: &str, held: impl Fn(&str) -> bool) -> String {
    edit::fresh_id(&format!("{prefix} "), held)
}

/// Open the project's, which gets the defaults if it has none.
pub fn open(window: &mut Window, cx: &mut App) {
    let Some(path) = NavTypes::path() else {
        return;
    };
    if !engine_fs::virtual_fs::is_file(&path) {
        let text = NavTypes::default().to_text();
        if let Err(why) = engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes()) {
            tracing::error!("{} was not made: {why}", path.display());
            return;
        }
    }
    window.dispatch_action(Box::new(OpenAsset { path }), cx);
}

impl TypesEditor {
    pub fn open(file: PathBuf, cx: &mut Context<Self>) -> Self {
        track_asset(cx);
        let read = engine_fs::virtual_fs::read_to_string(&file).map_err(|why| why.to_string());
        let (types, broken) = match read.and_then(|text| NavTypes::parse(&text)) {
            Ok(types) => (types, None),
            Err(why) => (NavTypes::default(), Some(why)),
        };
        Self {
            file,
            types: Arc::new(types),
            broken,
            failed: None,
            history: Arc::new(Mutex::new(History::with_capacity(200))),
            fields: HashMap::new(),
            colors: HashMap::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn set_undo_service(&mut self, service: &UndoService) {
        service.adopt(&DocumentId::for_path(&self.file), &self.history);
    }

    fn edit(&mut self, of: String, cx: &mut Context<Self>, change: impl FnOnce(&mut NavTypes)) {
        let before = self.types.clone();
        change(Arc::make_mut(&mut self.types));
        if before != self.types {
            let after = self.types.clone();
            let step = Step { of, before, after };
            plugin_editor_api::undo::lock(&self.history).push(step);
        }
        cx.notify();
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        let types = &mut self.types;
        plugin_editor_api::undo::lock(&self.history).undo(|step| {
            *types = step.before.clone();
            true
        });
        cx.notify();
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        let types = &mut self.types;
        plugin_editor_api::undo::lock(&self.history).redo(|step| {
            *types = step.after.clone();
            true
        });
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let text = self.types.to_text();
        self.failed = engine_fs::virtual_fs::write_file_atomically(&self.file, text.as_bytes())
            .err()
            .map(|why| why.to_string());
        if self.failed.is_none() {
            plugin_editor_api::undo::lock(&self.history).mark_saved();
        }
        cx.notify();
    }

    /// A text field of the row `at`, which writes what is typed as it is typed.
    fn field(
        &mut self,
        id: &'static str,
        at: usize,
        now: String,
        write: Write,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextInput {
        let key = format!("{id}/{at}");
        if let Some(field) = self.fields.get(&key) {
            // What is being typed is not touched: "1." is on its way to "1.5".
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
        let of = key.clone();
        cx.subscribe_in(
            &field,
            window,
            move |this, field, event: &InputEvent, window, cx| {
                // A field that is set from the document says so too.
                let typed = matches!(event, InputEvent::Change)
                    && field.read(cx).focus_handle(cx).is_focused(window);
                if typed {
                    let text = field.read(cx).text().to_string();
                    this.edit(of.clone(), cx, |types| write(types, at, &text));
                }
            },
        )
        .detach();
        let input = TextInput::new(&field).xsmall();
        self.fields.insert(key, field);
        input
    }

    fn color(
        &mut self,
        at: usize,
        now: Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ColorPicker {
        let picker = self.colors.entry(at).or_insert_with(|| {
            let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(now));
            cx.subscribe(&picker, move |this, _, event: &ColorPickerEvent, cx| {
                let ColorPickerEvent::Change(Some(color)) = event else {
                    return;
                };
                let hex = color.to_hex().to_lowercase();
                this.edit(format!("color/{at}"), cx, |types| {
                    if let Some(ground) = types.grounds.get_mut(at) {
                        ground.color = hex.chars().take(7).collect();
                    }
                });
            })
            .detach();
            picker
        });
        let picker = picker.clone();
        let hex = |color: Hsla| color.to_hex().chars().take(7).collect::<String>();
        if picker.read(cx).value().map(hex) != Some(hex(now)) {
            picker.update(cx, |picker, cx| picker.set_value(now, window, cx));
        }
        ColorPicker::new(&picker).xsmall()
    }

    fn remove(
        &self,
        id: &'static str,
        at: usize,
        cx: &mut Context<Self>,
        remove: fn(&mut NavTypes, usize),
    ) -> Button {
        Button::new((id, at))
            .ghost()
            .xsmall()
            .icon(IconName::Trash)
            .tooltip(t!("Npcs.Types.Remove").to_string())
            .on_click(cx.listener(move |this, _, _, cx| {
                // The rows after it move up; their fields follow.
                this.edit(String::new(), cx, |types| remove(types, at));
            }))
    }

    fn body(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut body = self.types.bodies[at].clone();
        let name = self.field(
            "body-name",
            at,
            body.name.clone(),
            |types, at, text| {
                if let Some(body) = types.bodies.get_mut(at) {
                    text.trim().clone_into(&mut body.name);
                }
            },
            window,
            cx,
        );
        const WRITES: [Write; 4] = [
            |types, at, text| write_number::<0>(types, at, text),
            |types, at, text| write_number::<1>(types, at, text),
            |types, at, text| write_number::<2>(types, at, text),
            |types, at, text| write_number::<3>(types, at, text),
        ];
        let muted = cx.theme().muted_foreground;
        let numbers: Vec<_> = NUMBERS
            .iter()
            .zip(WRITES)
            .map(|(&(title, of), write)| {
                let now = edit::number(f64::from(*of(&mut body)));
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(110.0))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted)
                            .child(t!(title).to_string()),
                    )
                    .child(self.field(title, at, now, write, window, cx))
            })
            .collect();
        let in_water = IN_WATER
            .iter()
            .enumerate()
            .map(|(nth, &(it, title, help))| {
                Button::new(("body-in-water", at * IN_WATER.len() + nth))
                    .xsmall()
                    .outline()
                    .selected(body.in_water == it)
                    .label(t!(title).to_string())
                    .tooltip(t!(help).to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit(String::new(), cx, |types| {
                            if let Some(body) = types.bodies.get_mut(at) {
                                body.in_water = it;
                            }
                        });
                    }))
            });
        let in_water = v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("Npcs.Types.InWater").to_string()),
            )
            .child(h_flex().flex_wrap().gap_1().children(in_water));
        let only = self.types.bodies.len() == 1;
        let remove = self.remove("body-remove", at, cx, |types, at| {
            drop(types.bodies.remove(at));
        });
        h_flex()
            .p_3()
            .gap_4()
            .items_start()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .child(drawing(&body, cx))
            .child(
                v_flex()
                    .w(px(240.0))
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(name)
                            .when(!only, |row| row.child(remove)),
                    )
                    .children(numbers)
                    .child(in_water),
            )
    }

    fn ground(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let ground = self.types.grounds[at].clone();
        let color = Hsla::parse_hex(&ground.color).unwrap_or(gpui::white());
        let name = self.field(
            "ground-name",
            at,
            ground.name.clone(),
            |types, at, text| {
                if let Some(ground) = types.grounds.get_mut(at) {
                    text.trim().clone_into(&mut ground.name);
                }
            },
            window,
            cx,
        );
        let cost = self.field(
            "ground-cost",
            at,
            edit::number(f64::from(ground.cost)),
            |types, at, text| {
                if let (Some(ground), Some(cost)) = (types.grounds.get_mut(at), number(text)) {
                    ground.cost = cost.max(0.01);
                }
            },
            window,
            cx,
        );
        h_flex()
            .gap_2()
            .child(self.color(at, color, window, cx))
            .child(div().w(px(200.0)).child(name))
            .child(div().w(px(80.0)).child(cost))
            .child(
                div()
                    .w(px(360.0))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(worth(ground.cost)),
            )
            .child(self.remove("ground-remove", at, cx, |types, at| {
                drop(types.grounds.remove(at));
            }))
    }

    /// Deep water, as the last of the kinds of ground.
    fn water(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let now = self.types.swim_cost;
        let cost = self.field(
            "swim-cost",
            0,
            edit::number(f64::from(now)),
            |types, _, text| {
                if let Some(cost) = number(text) {
                    types.swim_cost = cost.max(0.01);
                }
            },
            window,
            cx,
        );
        let muted = cx.theme().muted_foreground;
        let color = Hsla::parse_hex(DEEP_WATER).unwrap_or(gpui::white());
        h_flex()
            .gap_2()
            .child(div().size(px(20.0)).rounded_sm().bg(color))
            .child(
                div()
                    .w(px(200.0))
                    .text_sm()
                    .child(t!("Npcs.Types.DeepWater").to_string()),
            )
            .child(div().w(px(80.0)).child(cost))
            .child(
                div()
                    .w(px(360.0))
                    .text_xs()
                    .text_color(muted)
                    .child(worth(now)),
            )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let menus = plugin_editor_api::EditorMenuStrip::new("nav-types-menus")
            .menu(plugin_editor_api::EditorMenu::new("Edit").undo_redo(
                "Undo",
                "Redo",
                Some(self.history.clone() as _),
            ))
            .action_context(self.focus.clone());
        let failed = self.failed.as_ref();
        let failed = failed.map(|why| t!("Npcs.Behavior.NotSaved", why = why).to_string());
        h_flex()
            .w_full()
            .h(px(44.0))
            .px_2()
            .gap_1()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(menus)
            .child(
                Button::new("nav-types-save")
                    .ghost()
                    .small()
                    .icon(IconName::FloppyDisk)
                    .tooltip(t!("Npcs.Behavior.Save").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .children(failed.map(|why| div().text_xs().text_color(theme.danger).child(why)))
    }
}

fn write_number<const N: usize>(types: &mut NavTypes, at: usize, text: &str) {
    if let (Some(body), Some(number)) = (types.bodies.get_mut(at), number(text)) {
        *NUMBERS[N].1(body) = number;
    }
}

/// What a cost means to who walks there.
fn worth(cost: f32) -> String {
    let times = |cost: f32| edit::number(f64::from(cost));
    if cost > 1.0 {
        t!("Npcs.Types.Avoided", times = times(cost)).to_string()
    } else if cost < 1.0 {
        t!("Npcs.Types.Preferred", times = times(1.0 / cost.max(0.01))).to_string()
    } else {
        t!("Npcs.Types.Plain").to_string()
    }
}

/// A color for the nth ground, as far as can be from those before it.
fn hue(nth: usize) -> String {
    let turn = (0.09 + nth as f32 * 0.618_034).fract();
    gpui::hsla(turn, 0.5, 0.55, 1.0).to_hex().to_lowercase()
}

/// The body on flat ground, between the steepest slope and the highest step it
/// takes, all to one scale.
fn drawing(body: &BodyType, cx: &App) -> impl IntoElement + use<> {
    const WIDE: f32 = 220.0;
    const HIGH: f32 = 150.0;
    let body = body.body();
    let (ground, person) = (cx.theme().muted, cx.theme().primary);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let across = body.radius * 2.0;
            let tallest = (body.height.max(body.step) * 1.15).max(across * 3.0 * HIGH / WIDE);
            let scale = (HIGH - 24.0) / tallest;
            let floor = HIGH - 16.0;
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let (left, right) = (WIDE * 0.5 - across * scale, WIDE * 0.5 + across * scale);
            // How far up the slope is at the edge of the drawing.
            let rise = left * body.slope.clamp(0.0, 89.0).to_radians().tan();
            let (edge, top) = if rise > floor {
                (left - left * floor / rise, 0.0)
            } else {
                (0.0, floor - rise)
            };
            let step = (floor - body.step * scale).max(0.0);
            let mut path = PathBuilder::fill();
            path.move_to(at(edge, top));
            path.line_to(at(left, floor));
            path.line_to(at(right, floor));
            path.line_to(at(right, step));
            path.line_to(at(WIDE, step));
            path.line_to(at(WIDE, HIGH));
            path.line_to(at(0.0, HIGH));
            path.line_to(at(0.0, top));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, ground);
            }
            let size = size(px(across * scale), px(body.height * scale));
            let from = at((WIDE - across * scale) * 0.5, floor - body.height * scale);
            let round = px((across * scale * 0.5).min(body.height * scale * 0.5));
            window.paint_quad(gpui::fill(Bounds::new(from, size), person).corner_radii(round));
        },
    )
    .w(px(WIDE))
    .h(px(HIGH))
    .flex_shrink_0()
}

impl Render for TypesEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .key_context("NavigationTypes")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &plugin_editor_api::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &plugin_editor_api::Redo, _, cx| this.redo(cx)));
        if let Some(why) = &self.broken {
            let cannot = t!("Npcs.Types.CannotOpen").to_string();
            let why = div().text_sm().child(why.clone());
            return root
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().text_color(theme.danger).child(cannot))
                .child(why.text_color(theme.muted_foreground));
        }
        let head = |title: String, help: String, add: Button| {
            let help = div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(help);
            let title = div().font_weight(FontWeight::SEMIBOLD).child(title);
            h_flex()
                .gap_3()
                .child(v_flex().gap_1().child(title).child(help))
                .child(add)
        };
        let add_body = Button::new("body-add")
            .small()
            .icon(IconName::Plus)
            .label(t!("Npcs.Types.AddBody").to_string())
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit(String::new(), cx, |types| {
                    let name = fresh("Body", |name| types.bodies.iter().any(|it| it.name == name));
                    types.bodies.push(BodyType {
                        name,
                        ..BodyType::default()
                    });
                });
            }));
        let full = self.types.grounds.len() >= MOST_GROUNDS;
        let add_ground = Button::new("ground-add")
            .small()
            .icon(IconName::Plus)
            .label(t!("Npcs.Types.AddGround").to_string())
            .on_click(cx.listener(move |this, _, _, cx| {
                if full {
                    return;
                }
                this.edit(String::new(), cx, |types| {
                    let held = |name: &str| types.grounds.iter().any(|it| it.name == name);
                    types.grounds.push(GroundType {
                        name: fresh("Ground", held),
                        color: hue(types.grounds.len()),
                        ..GroundType::default()
                    });
                });
            }));
        let bodies: Vec<_> = (0..self.types.bodies.len())
            .map(|at| self.body(at, window, cx))
            .collect();
        let grounds: Vec<_> = (0..self.types.grounds.len())
            .map(|at| self.ground(at, window, cx))
            .collect();
        let water = self.water(window, cx);
        root.child(self.toolbar(cx)).child(
            v_flex()
                .id("nav-types")
                .flex_1()
                .min_h_0()
                .p_4()
                .gap_3()
                .overflow_y_scroll()
                .child(head(
                    t!("Npcs.Types.Bodies").to_string(),
                    t!("Npcs.Types.BodiesHelp").to_string(),
                    add_body,
                ))
                .child(h_flex().flex_wrap().gap_3().children(bodies))
                .child(head(
                    t!("Npcs.Types.Grounds").to_string(),
                    t!("Npcs.Types.GroundsHelp").to_string(),
                    add_ground,
                ))
                .children(grounds)
                .child(water),
        )
    }
}
