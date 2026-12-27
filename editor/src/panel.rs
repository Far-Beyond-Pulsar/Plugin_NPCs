//! The Navigation panel: the tools, what the path says, and what the level
//! has. An object's own settings are in Properties, as everything's are.

use std::any::Any;
use std::sync::Arc;

use engine_backend::scene::{Name, SceneWorldExt as _, attachments};
use glam::DVec3;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_component::adjust;
use npcs_component::navigation::{self, Navigation};
use npcs_component::probe::Tool;
use npcs_component::route::PATROL_ROUTE_CLASS_NAME;
use npcs_component::senses::SENSES_CLASS_NAME;
use npcs_component::{NavAgentComponent, NavAreaComponent, NavLinkComponent, NavmeshComponent};
use pulsar_scenedb::World;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use ui_level_editor::LevelEditorState;
use ui_level_editor::commands::{SceneCommand, TypedComponent, execute_command};
use ui_level_editor::extend::{add_object, spawn_frame_pump};
use ui_level_editor::scene_edit::{ObjectType, Transform};

use crate::mode::{hint, show_new_navmesh, with_probe};
use crate::npc_memory::{self, Memory, Slot};

type SharedState = Arc<parking_lot::RwLock<LevelEditorState>>;

const TOOLS: [(Tool, &str); 5] = [
    (Tool::TestPath, "Npcs.Navigation.TestPath"),
    (Tool::BlockArea, "Npcs.Navigation.BlockArea"),
    (Tool::PaintGround, "Npcs.Navigation.PaintGround"),
    (Tool::AddLink, "Npcs.Navigation.AddLink"),
    (Tool::Adjust, "Npcs.Navigation.Adjust"),
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Navmesh,
    Blocked,
    Ground,
    Link,
}

/// A row of the list.
#[derive(Clone, PartialEq)]
struct Item {
    object: String,
    name: String,
    about: String,
    kind: Kind,
    selected: bool,
}

/// Everything the panel shows; it is drawn again when this changes.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    has_navmesh: bool,
    tool: Tool,
    body: String,
    bodies: Vec<(String, String)>,
    grounds: Vec<String>,
    /// What the path says, and whether it is bad news.
    verdict: Option<(String, bool)>,
    has_path: bool,
    updating: bool,
    items: Vec<Item>,
}

pub struct NavigationPanel {
    state: SharedState,
    focus: FocusHandle,
    shown: Shown,
    /// The ground Paint ground paints.
    ground: String,
    /// The selected NPC's own memory values.
    pub(crate) memory: Memory,
}

impl NavigationPanel {
    pub fn new(state: SharedState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        spawn_frame_pump(&cx.entity(), window, |this, _, cx| {
            this.finish_drag();
            show_new_navmesh(&this.state.read());
            let who = npc_memory::selected(&this.state.read());
            if this.memory.follow(who, cx) {
                cx.notify();
            }
            let shown = Shown::read(&this.state.read());
            if shown != this.shown {
                this.shown = shown;
                cx.notify();
            }
        });
        let shown = Shown::read(&state.read());
        let ground = shown.grounds.first().cloned().unwrap_or_default();
        Self {
            state,
            focus: cx.focus_handle(),
            shown,
            ground,
            memory: Memory::default(),
        }
    }

    /// Set the selected NPC's own memory value from what was typed.
    pub(crate) fn set_memory(&mut self, slot: &Slot, text: &str) {
        self.memory.set(&mut self.state.write(), slot, text);
    }

    /// Make the object that a drag on the level asked for.
    fn finish_drag(&self) {
        // Looked at every frame, so only read until there is one.
        let waiting = navigation::of(&self.state.read().scene.world())
            .is_some_and(|n| n.read().probe.finished.is_some());
        if !waiting {
            return;
        }
        let mut state = self.state.write();
        let Some((tool, [a, b])) = with_probe(&state, |probe| probe.finished.take()).flatten()
        else {
            return;
        };
        if tool == Tool::Adjust {
            adjust_selected(&mut state, a, b);
            return;
        }
        if let Some((name, position, component)) = object_for(tool, a, b, &self.ground) {
            let transform = Transform {
                position: position.to_array(),
                ..Transform::default()
            };
            add_object(
                &mut state,
                &name,
                ObjectType::Empty,
                transform,
                vec![component],
            );
        }
    }

    fn act(
        &self,
        act: impl Fn(&mut LevelEditorState) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let state = self.state.clone();
        cx.listener(move |_, _: &ClickEvent, _, cx| {
            act(&mut state.write());
            cx.notify();
        })
    }

    fn empty(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .p_4()
            .gap_3()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Walking)
                    .size_8()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .text_center()
                    .child(t!("Npcs.Navigation.Empty").to_string()),
            )
            .child(
                div()
                    .text_xs()
                    .text_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Npcs.Navigation.EmptyHelp").to_string()),
            )
            .child(
                Button::new("npcs-add-navmesh")
                    .primary()
                    .small()
                    .label(t!("Npcs.Navigation.AddNavmesh").to_string())
                    .on_click(self.act(add_navmesh, cx)),
            )
            .into_any_element()
    }

    /// A row of buttons of which one is chosen.
    fn choice(
        &self,
        id: &'static str,
        options: Vec<(SharedString, bool, Box<dyn Fn(&mut Self)>)>,
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_1()
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(index, (label, chosen, choose))| {
                        Button::new((id, index))
                            .small()
                            .outline()
                            .selected(chosen)
                            .label(label)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                choose(this);
                                cx.notify();
                            }))
                    }),
            )
    }
}

/// Change what a drag from `a` to `b` takes hold of on the selected objects,
/// as one undo step.
fn adjust_selected(state: &mut LevelEditorState, a: DVec3, b: DVec3) {
    let world = state.scene.world();
    let objects: Vec<_> = state
        .scene
        .selected_objects()
        .iter()
        .filter_map(|id| world.entity_for(id))
        .collect();
    let change = adjust::drag(&world, &objects, a, b);
    let change = change.and_then(|change| {
        let id = world.stable_id_of(change.object)?.to_owned();
        Some((id, change))
    });
    drop(world);
    let Some((id, change)) = change else {
        return;
    };
    let (class, prop, value): (_, _, Box<dyn Any + Send>) = match change.value {
        adjust::Value::Points(points) => (PATROL_ROUTE_CLASS_NAME, "points", Box::new(points)),
        adjust::Value::Sight(metres) => (SENSES_CLASS_NAME, "sight", Box::new(metres)),
        adjust::Value::Hearing(metres) => (SENSES_CLASS_NAME, "hearing", Box::new(metres)),
    };
    drop(execute_command(
        state,
        SceneCommand::SetComponentProperty {
            id,
            class_name: class.into(),
            component_index: change.component,
            prop_name: prop.into(),
            value,
        },
    ));
}

fn object_for(
    tool: Tool,
    a: DVec3,
    b: DVec3,
    ground: &str,
) -> Option<(String, DVec3, TypedComponent)> {
    let size = (b - a).abs();
    // A click, or as good as one: a size to start from.
    let side = |metres: f64| {
        if size.x.max(size.z) < 0.5 {
            2.0
        } else {
            metres.max(0.25) as f32
        }
    };
    let middle = (a + b) * 0.5;
    let area = |blocks: bool, ground: &str| NavAreaComponent {
        size: [side(size.x), size.y as f32 + 2.0, side(size.z)],
        blocks,
        ground: ground.into(),
        ..NavAreaComponent::default()
    };
    // From just under the ground, so that it reaches the ground itself.
    let on_ground = middle + DVec3::Y * 0.8;
    match tool {
        Tool::TestPath | Tool::Adjust => None,
        Tool::BlockArea => Some((
            t!("Npcs.Navigation.BlockedArea").to_string(),
            on_ground,
            TypedComponent::new(area(true, "")),
        )),
        Tool::PaintGround => Some((
            ground.to_owned(),
            on_ground,
            TypedComponent::new(area(false, ground)),
        )),
        Tool::AddLink if a.distance(b) < 0.5 => None,
        Tool::AddLink => {
            let link = NavLinkComponent {
                from: [0.0; 3],
                to: (b - a).as_vec3().to_array(),
                cost: a.distance(b) as f32,
                ..NavLinkComponent::default()
            };
            Some((
                t!("Npcs.Navigation.Link").to_string(),
                a,
                TypedComponent::new(link),
            ))
        }
    }
}

/// A navmesh as large as the level. It can be given a box of its own in
/// Properties.
pub fn add_navmesh(state: &mut LevelEditorState) {
    add_object(
        state,
        &t!("Npcs.Navigation.Navmesh"),
        ObjectType::Empty,
        Transform::default(),
        vec![TypedComponent::new(NavmeshComponent::of_level())],
    );
}

/// How fast those of body `name` walk and run: as the first of them in the
/// level is set, or as a new one is.
fn speeds(world: &World, navigation: &Navigation, name: &str) -> (f32, f32) {
    let body = |name: &str| navigation.body(name).map(|body| body.name.clone());
    let shown = body(name);
    let mut agents = attachments::enabled_components::<NavAgentComponent>(world);
    let own = agents.find(|(_, _, agent)| body(&agent.body) == shown);
    let fresh = NavAgentComponent::default();
    let agent = own.map_or(&fresh, |(_, _, agent)| agent);
    (agent.walk_speed, agent.run_speed)
}

impl Shown {
    fn read(state: &LevelEditorState) -> Self {
        let world = state.scene.world();
        let selected = state.scene.selected_objects();
        let mut items = Vec::new();
        let mut add = |owner, about: String, kind| {
            let object = world.stable_id_of(owner).unwrap_or_default().to_owned();
            let name = world
                .get::<Name>(owner)
                .map(|name| name.0.clone())
                .unwrap_or_default();
            items.push(Item {
                selected: selected.contains(&object),
                object,
                name,
                about,
                kind,
            });
        };
        for (_, owner, navmesh) in attachments::enabled_components::<NavmeshComponent>(&world) {
            let [x, _, z] = navmesh.size;
            add(owner, format!("{x:.0} × {z:.0} m"), Kind::Navmesh);
        }
        for (_, owner, link) in attachments::enabled_components::<NavLinkComponent>(&world) {
            let way = if link.both_ways {
                t!("Npcs.Navigation.BothWays")
            } else {
                t!("Npcs.Navigation.OneWay")
            };
            add(owner, way.to_string(), Kind::Link);
        }
        for (_, owner, area) in attachments::enabled_components::<NavAreaComponent>(&world) {
            if area.blocks {
                add(
                    owner,
                    t!("Npcs.Navigation.Blocked").to_string(),
                    Kind::Blocked,
                );
            } else {
                add(owner, area.ground.clone(), Kind::Ground);
            }
        }
        let Some(navigation) = navigation::of(&world) else {
            return Self {
                items,
                ..Self::default()
            };
        };
        let now = navigation.read();
        let probe = &now.probe;
        let verdict = match &probe.route {
            Some(Ok(route)) if route.partial => {
                Some((t!("Npcs.Navigation.NotConnected").to_string(), true))
            }
            Some(Ok(route)) => {
                let length = t!(
                    "Npcs.Navigation.Length",
                    metres = format!("{:.1}", route.length)
                );
                let (walks, runs) = speeds(&world, &now, &probe.body);
                // A link may take a time of its own.
                let takes = |id| {
                    let link = world.get::<NavLinkComponent>(pulsar_scenedb::Entity::from_bits(id));
                    link.map(|link| f64::from(link.seconds))
                        .filter(|&s| s > 0.0)
                };
                let seconds =
                    |speed: f32| format!("{:.1}", route.seconds_with(speed.into(), takes));
                let time = t!(
                    "Npcs.Navigation.Time",
                    walk = seconds(walks),
                    run = seconds(runs)
                );
                Some((format!("{length}\n{time}"), false))
            }
            Some(Err(npcs_nav::PathProblem::StartOffMesh)) => {
                Some((t!("Npcs.Navigation.StartOff").to_string(), true))
            }
            Some(Err(npcs_nav::PathProblem::GoalOffMesh)) => {
                Some((t!("Npcs.Navigation.GoalOff").to_string(), true))
            }
            Some(Err(problem)) => Some((problem.to_string(), true)),
            None => None,
        };
        Self {
            has_navmesh: true,
            tool: probe.tool,
            body: now
                .body(&probe.body)
                .map(|body| body.name.clone())
                .unwrap_or_default(),
            bodies: now
                .bodies
                .iter()
                .filter(|body| body.planet().is_none())
                .map(|body| {
                    (
                        body.name.clone(),
                        format!("{:.1} m", body.body.radius * 2.0),
                    )
                })
                .collect(),
            grounds: now
                .types
                .grounds
                .iter()
                .map(|ground| ground.name.clone())
                .collect(),
            verdict,
            has_path: probe.from.is_some(),
            updating: probe.building || probe.waiting > 0 || now.is_settling(),
            items,
        }
    }
}

impl EventEmitter<ui::dock::PanelEvent> for NavigationPanel {}

impl Focusable for NavigationPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ui::dock::Panel for NavigationPanel {
    fn panel_name(&self) -> &'static str {
        "npcs.navigation"
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        t!("Npcs.Navigation.Title").to_string().into_any_element()
    }
}

impl Render for NavigationPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus);
        if !self.shown.has_navmesh {
            return root.child(self.empty(cx));
        }
        let shown = self.shown.clone();
        let heading = |text: String| {
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(text)
        };

        let tools = TOOLS.map(
            |(tool, key)| -> (SharedString, bool, Box<dyn Fn(&mut Self)>) {
                let choose = move |this: &mut Self| {
                    with_probe(&this.state.read(), |probe| {
                        probe.tool = tool;
                        probe.changes += 1;
                    });
                };
                (
                    t!(key).to_string().into(),
                    shown.tool == tool,
                    Box::new(choose),
                )
            },
        );
        let mut controls = v_flex()
            .flex_shrink_0()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(self.choice("npcs-tool", tools.into(), cx))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint(shown.tool)),
            );
        if shown.tool == Tool::PaintGround {
            let grounds = shown.grounds.iter().cloned().map(
                |ground| -> (SharedString, bool, Box<dyn Fn(&mut Self)>) {
                    let chosen = ground == self.ground;
                    (
                        ground.clone().into(),
                        chosen,
                        Box::new(move |this| this.ground = ground.clone()),
                    )
                },
            );
            let grounds = grounds.collect();
            controls = controls.child(self.choice("npcs-ground", grounds, cx));
        }
        if let Some((verdict, bad)) = shown
            .verdict
            .clone()
            .filter(|_| shown.tool == Tool::TestPath)
        {
            let color = if bad { theme.danger } else { theme.success };
            controls = controls.child(div().text_sm().text_color(color).child(verdict));
        }
        if shown.has_path && shown.tool == Tool::TestPath {
            let clear = self.act(
                |state| {
                    with_probe(state, |probe| probe.clear());
                },
                cx,
            );
            controls = controls.child(
                h_flex().child(
                    Button::new("npcs-clear")
                        .small()
                        .ghost()
                        .label(t!("Npcs.Navigation.Clear").to_string())
                        .on_click(clear),
                ),
            );
        }
        if shown.bodies.len() > 1 {
            let bodies = shown.bodies.iter().cloned().map(
                |(name, width)| -> (SharedString, bool, Box<dyn Fn(&mut Self)>) {
                    let chosen = name == shown.body;
                    let label = format!("{name}, {width}");
                    let choose = move |this: &mut Self| {
                        with_probe(&this.state.read(), |probe| {
                            probe.body.clone_from(&name);
                            probe.changes += 1;
                        });
                    };
                    (label.into(), chosen, Box::new(choose))
                },
            );
            let bodies = bodies.collect();
            controls = controls
                .child(heading(t!("Npcs.Navigation.ShownFor").to_string()))
                .child(self.choice("npcs-body", bodies, cx));
        }

        let rows = shown.items.iter().enumerate().map(|(index, item)| {
            let (icon, color) = match item.kind {
                Kind::Navmesh => (IconName::Map, theme.primary),
                Kind::Blocked => (IconName::MapXmark, theme.danger),
                Kind::Ground => (IconName::Droplet, theme.warning),
                Kind::Link => (IconName::PathArrow, theme.success),
            };
            let object = item.object.clone();
            let select = self.act(
                move |state| {
                    drop(execute_command(
                        state,
                        SceneCommand::SelectObject {
                            id: Some(object.clone()),
                        },
                    ))
                },
                cx,
            );
            h_flex()
                .id(("npcs-item", index))
                .w_full()
                .px_3()
                .py_1()
                .gap_2()
                .cursor_pointer()
                .when(item.selected, |row| row.bg(theme.list_active))
                .hover(|row| row.bg(theme.list_hover))
                .on_click(select)
                .child(Icon::new(icon).small().text_color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(item.about.clone()),
                )
        });
        let rows: Vec<_> = rows.collect();
        let status = if shown.updating {
            t!("Npcs.Navigation.Updating")
        } else {
            t!("Npcs.Navigation.UpToDate")
        };
        root.child(controls)
            .child(
                div()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .child(heading(t!("Npcs.Navigation.InThisLevel").to_string())),
            )
            .child(
                v_flex()
                    .id("npcs-items")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .children(self.memory.section(window, cx))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .justify_between()
                    .p_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(status.to_string()),
                    )
                    .child(
                        Button::new("npcs-types")
                            .small()
                            .ghost()
                            .label(t!("Npcs.Types.Open").to_string())
                            .on_click(|_, window, cx| crate::types::open(window, cx)),
                    )
                    .child(
                        Button::new("npcs-another")
                            .small()
                            .ghost()
                            .label(t!("Npcs.Navigation.AddNavmesh").to_string())
                            .on_click(self.act(add_navmesh, cx)),
                    ),
            )
    }
}
