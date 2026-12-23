//! The Navigation mode: what the pointer does on the level.

use std::sync::Arc;

use engine_backend::subsystems::render::ToolRay;
use gpui::{AppContext as _, MouseButton};
use npcs_component::navigation;
use npcs_component::probe::{Probe, Tool};
use rust_i18n::t;
use ui_level_editor::{
    LevelEditorState, ModeLayout, ModePanelContext, PointerKind, StatusReadout, ToolMode,
    ToolModeContext, ToolModeId, ToolPointerEvent, ToolPointerResult,
};

pub const NAVIGATION_MODE: ToolModeId = ToolModeId("npcs.navigation");

#[derive(Clone, Copy, Default)]
pub struct NavigationMode;

/// Read or change what the mode shows; `None` while the level has no navmesh.
/// The Create menu's NPC: it can walk, sense and be sensed. What it does is
/// the behavior it is given.
pub fn create_npc(state: &mut LevelEditorState) -> ui_level_editor::commands::CommandResult {
    use npcs_component::{
        AiControllerComponent, NavAgentComponent, NoticeableComponent, SensesComponent,
    };
    use ui_level_editor::commands::TypedComponent;
    let parts = vec![
        TypedComponent::new(NavAgentComponent::default()),
        TypedComponent::new(SensesComponent::default()),
        TypedComponent::new(NoticeableComponent::default()),
        TypedComponent::new(AiControllerComponent::default()),
    ];
    ui_level_editor::extend::add_object(
        state,
        "NPC",
        ui_level_editor::scene_edit::ObjectType::Empty,
        Default::default(),
        parts,
    )
}

pub fn create_npc_label() -> String {
    rust_i18n::t!("Npcs.Create").to_string()
}

pub(crate) fn with_probe<T>(
    state: &LevelEditorState,
    change: impl FnOnce(&mut Probe) -> T,
) -> Option<T> {
    let navigation = navigation::of(&state.scene.world())?;
    let mut navigation = navigation.write();
    Some(change(&mut navigation.probe))
}

/// The level's first navmesh was added while the mode was open: show it.
pub(crate) fn show_new_navmesh(state: &LevelEditorState) {
    let open = state.editor.tool_mode_registry.selected_id() == NAVIGATION_MODE;
    if open && with_probe(state, |probe| !probe.on) == Some(true) {
        show(state, true);
    }
}

fn show(state: &LevelEditorState, on: bool) {
    with_probe(state, |probe| {
        probe.on = on;
        probe.changes += 1;
    });
}

pub(crate) fn hint(tool: Tool) -> String {
    match tool {
        Tool::TestPath => t!("Npcs.Navigation.TestPathHint"),
        Tool::BlockArea => t!("Npcs.Navigation.BlockAreaHint"),
        Tool::PaintGround => t!("Npcs.Navigation.PaintGroundHint"),
        Tool::AddLink => t!("Npcs.Navigation.AddLinkHint"),
    }
    .to_string()
}

impl ToolMode for NavigationMode {
    fn id(&self) -> ToolModeId {
        NAVIGATION_MODE
    }

    fn label(&self) -> String {
        t!("Npcs.Navigation.Title").to_string()
    }

    fn icon(&self) -> ui::IconName {
        ui::IconName::Walking
    }

    fn description(&self) -> String {
        t!("Npcs.Navigation.Description").to_string()
    }

    fn layout(&self) -> ModeLayout {
        ModeLayout {
            show_right_dock: true,
            dock_width: None,
        }
    }

    fn build_panels(
        &self,
        ctx: &mut ModePanelContext<'_, '_>,
    ) -> Vec<Arc<dyn ui::dock::PanelView>> {
        let state = ctx.state.clone();
        let window = &mut *ctx.window;
        vec![Arc::new(ctx.cx.new(|cx| {
            super::panel::NavigationPanel::new(state, window, cx)
        }))]
    }

    fn on_mode_entered(&mut self, ctx: &mut ToolModeContext) {
        show(ctx.state, true);
    }

    fn on_mode_exited(&mut self, ctx: &mut ToolModeContext) {
        show(ctx.state, false);
    }

    fn status(&self, ctx: &ToolModeContext) -> Option<StatusReadout> {
        let text = with_probe(ctx.state, |probe| hint(probe.tool))
            .unwrap_or_else(|| t!("Npcs.Navigation.Empty").to_string());
        Some(StatusReadout {
            text,
            tooltip: None,
        })
    }

    fn on_pointer(
        &mut self,
        event: &ToolPointerEvent,
        ctx: &mut ToolModeContext,
    ) -> ToolPointerResult {
        let keys = event.holding_mods;
        // Ctrl and Shift select, as in Level Edit.
        if event.button != Some(MouseButton::Left)
            || keys.alt
            || keys.control
            || keys.platform
            || keys.shift
        {
            return ToolPointerResult::PassThrough;
        }
        let known = match event.kind {
            PointerKind::Down => with_probe(ctx.state, Probe::press),
            PointerKind::Drag => Some(()),
            PointerKind::Up => {
                with_probe(ctx.state, Probe::release);
                return ToolPointerResult::PassThrough;
            }
            _ => None,
        };
        if known.is_none() {
            return ToolPointerResult::PassThrough;
        }
        // On the render thread, where the ray starts at the camera's exact
        // place, on a planet too.
        ToolPointerResult::Ray(ToolRay(Arc::new(|world, eye, direction, start| {
            if let Some(navigation) = navigation::of(world) {
                navigation.write().probe.point(eye, direction, start);
            }
        })))
    }

    fn clone_box(&self) -> Box<dyn ToolMode> {
        Box::new(*self)
    }
}
