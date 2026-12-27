//! The editor's window: the toolbar, the three columns, and the canvas.

use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use graphy_gpui::canvas::GraphCanvas;
use graphy_render::Vec2;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::{DockChannel, DockItem, Panel, PanelEvent, PanelView};
use ui::workspace::Workspace;
use ui::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use super::editor::BehaviorEditor;
use super::memory::{MemoryPanel, OutlinePanel, TasksPanel};
use super::properties::PropertiesPanel;

impl BehaviorEditor {
    pub(super) fn make_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.entity().downgrade();
        let workspace =
            cx.new(|cx| Workspace::new_with_channel("behavior-editor", DockChannel(1), window, cx));
        workspace.update(cx, |workspace, cx| {
            let dock = workspace.dock_area().downgrade();
            let canvas: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| CanvasPanel::new(editor.clone(), cx)));
            let memory: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| MemoryPanel::new(editor.clone(), cx)));
            let outline: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| OutlinePanel::new(editor.clone(), cx)));
            let tasks: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| TasksPanel::new(editor.clone(), cx)));
            let properties: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| PropertiesPanel::new(editor, cx)));
            let center = DockItem::tabs(vec![canvas], Some(0), &dock, window, cx);
            let left = DockItem::tabs(vec![memory, tasks, outline], Some(0), &dock, window, cx);
            let right = DockItem::tabs(vec![properties], Some(0), &dock, window, cx);
            workspace.initialize(center, Some(left), Some(right), None, window, cx);
        });
        self.workspace = Some(workspace);
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let menus = plugin_editor_api::EditorMenuStrip::new("behavior-editor-menus")
            .menu(plugin_editor_api::EditorMenu::new("Edit").undo_redo(
                "Undo",
                "Redo",
                Some(self.history.clone() as _),
            ))
            .action_context(self.front().read(cx).focus_handle(cx));
        let faults = self
            .problems
            .iter()
            .filter(|problem| !problem.harmless)
            .count();
        let (color, status) = match (&self.failed, self.problems.first()) {
            (Some(error), _) => (
                theme.danger,
                t!("Npcs.Behavior.NotSaved", why = error).to_string(),
            ),
            (None, Some(first)) if faults > 0 => (
                theme.danger,
                t!("Npcs.Behavior.DoesNotRun", why = first.message).to_string(),
            ),
            (None, Some(first)) => (theme.warning, first.message.clone()),
            (None, None) => (
                theme.muted_foreground,
                t!("Npcs.Behavior.Sound").to_string(),
            ),
        };
        let graph_problem = self
            .graph_problems
            .first()
            .filter(|_| self.failed.is_none() && faults == 0)
            .cloned();
        let (color, status) = match &graph_problem {
            Some(problem) => (
                theme.danger,
                t!("Npcs.Behavior.DoesNotRun", why = problem.message).to_string(),
            ),
            None => (color, status),
        };
        let at = self
            .problems
            .iter()
            .find_map(|problem| problem.node.clone());
        h_flex()
            .w_full()
            .h(px(44.0))
            .px_2()
            .gap_1()
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(menus)
            .child(
                Button::new("behavior-save")
                    .ghost()
                    .small()
                    .icon(IconName::FloppyDisk)
                    .tooltip(t!("Npcs.Behavior.Save").to_string())
                    .on_click(cx.listener(|editor, _, _, cx| editor.save(cx))),
            )
            .child(
                Button::new("behavior-add")
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("Npcs.Behavior.AddNode").to_string())
                    .on_click(cx.listener(|editor, _, _, cx| {
                        let tree = editor.open.is_none();
                        editor.front().update(cx, |canvas, cx| {
                            let (pan, zoom) = canvas.view();
                            let at = graphy_render::Vec2::new(16.0, 16.0);
                            // Below everything: a card added this way comes last.
                            let y = if tree {
                                f32::MAX
                            } else {
                                (at.y + 80.0) / zoom - pan.y
                            };
                            let below = graphy_render::Vec2::new(at.x / zoom - pan.x, y);
                            canvas.open_picker(at, below, None, cx);
                        });
                    })),
            )
            .child(
                Button::new("behavior-frame")
                    .ghost()
                    .small()
                    .icon(IconName::Maximize)
                    .tooltip(t!("Npcs.Behavior.Frame").to_string())
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.front().update(cx, |canvas, cx| canvas.frame_all(cx))
                    })),
            )
            .child(self.watch_button(cx))
            .child(self.record_button(cx))
            .child(
                div()
                    .id("behavior-status")
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .text_xs()
                    .text_color(color)
                    .when_some(graph_problem.clone(), |status, problem| {
                        status.cursor_pointer().on_click(
                            cx.listener(move |editor, _, _, cx| editor.show_problem(&problem, cx)),
                        )
                    })
                    .when_some(at.filter(|_| graph_problem.is_none()), |status, card| {
                        status.cursor_pointer().on_click(
                            cx.listener(move |editor, _, _, cx| editor.show_card(&card, cx)),
                        )
                    })
                    .child(status),
            )
    }

    fn tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = super::editor::graph_theme(cx);
        let canvas = self.front().clone();
        let framed = self
            .open
            .as_mut()
            .map_or(&mut self.framed, |open| &mut open.framed);
        let frame = framed.is_due(canvas.read(cx));
        canvas.update(cx, |canvas, cx| {
            if canvas.theme() != &theme {
                canvas.set_theme(theme, cx);
            }
            if frame {
                canvas.frame_all(cx);
                framed.note(canvas);
            }
        });
        let trail = self.trail(cx);
        v_flex()
            .relative()
            .size_full()
            .on_action(cx.listener(|editor, _: &plugin_editor_api::Undo, _, cx| editor.undo(cx)))
            .on_action(cx.listener(|editor, _: &plugin_editor_api::Redo, _, cx| editor.redo(cx)))
            .children(trail)
            .child(div().flex_1().min_h_0().w_full().child(canvas))
            .children(self.replay_bar(cx))
            .children(self.watched(cx))
            .when(
                self.open.is_none() && self.behavior.nodes.is_empty(),
                |tree| {
                    tree.child(
                        div()
                            .absolute()
                            .bottom_4()
                            .w_full()
                            .text_center()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("Npcs.Behavior.Empty").to_string()),
                    )
                },
            )
            .into_any_element()
    }
}

impl Render for BehaviorEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .key_context("BehaviorEditor")
            .track_focus(&self.focus);
        if let Some(why) = &self.broken {
            return root
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_color(theme.danger)
                        .child(t!("Npcs.Behavior.CannotOpen").to_string()),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(why.clone()),
                );
        }
        root.child(self.toolbar(cx))
            .child(div().flex_1().min_h_0().children(self.workspace.clone()))
    }
}

/// Keeps the whole of a graph in view until its author moves the view: the
/// columns beside the canvas find their widths after it is first drawn.
#[derive(Default)]
pub struct Framed(Option<(Vec2, (Vec2, f32))>);

impl Framed {
    fn is_due(&self, canvas: &GraphCanvas) -> bool {
        let viewport = canvas.viewport();
        viewport.x > 1.0
            && self
                .0
                .is_none_or(|(size, view)| size != viewport && view == canvas.view())
    }

    fn note(&mut self, canvas: &GraphCanvas) {
        self.0 = Some((canvas.viewport(), canvas.view()));
    }
}

struct CanvasPanel {
    editor: WeakEntity<BehaviorEditor>,
    focus: FocusHandle,
}

impl CanvasPanel {
    fn new(editor: WeakEntity<BehaviorEditor>, cx: &mut Context<Self>) -> Self {
        watch(&editor, cx);
        Self {
            editor,
            focus: cx.focus_handle(),
        }
    }
}

/// Draw a panel again whenever the behavior changes.
pub(super) fn watch<P: 'static>(editor: &WeakEntity<BehaviorEditor>, cx: &mut Context<P>) {
    if let Some(editor) = editor.upgrade() {
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
    }
}

impl EventEmitter<PanelEvent> for CanvasPanel {}

impl Focusable for CanvasPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for CanvasPanel {
    fn panel_name(&self) -> &'static str {
        "behavior-tree"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        t!("Npcs.Behavior.Tree").to_string().into_any_element()
    }
}

impl Render for CanvasPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.editor.upgrade().map_or_else(
            || div().into_any_element(),
            |editor| editor.update(cx, |editor, cx| editor.tree(cx)),
        )
    }
}
