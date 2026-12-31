//! What the NPC plugin registers for the editor (the `editor` feature).

use std::sync::Arc;

use engine_backend::subsystems::render::EditorLinesRegistration;
use npcs_component::build::{self, NavmeshBuilder};
use npcs_component::scripts::GraphCompiler;
use npcs_editor::NavigationMode;
use npcs_editor::ai_tools;
use npcs_editor::behavior::{BehaviorProvider, PROVIDER, graphs};
use npcs_editor::create;
use npcs_editor::overlay::{NavigationOverlay, SelectedOverlay};
use plugin_manager::PluginEditorProvider;
use pulsar_world_registry::{ScenePayloadRegistration, SceneSubsystemRegistration};
use ui_level_editor::extend::{
    AiToolNamespace, CreateEntry, SaveHook, ToolModeRegistration, UnsavedEdits,
};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Navmeshes follow the level's colliders as they are edited.
    p.add(SceneSubsystemRegistration {
        origin: p.origin(),
        name: NavmeshBuilder::NAME,
        install: |scene| scene.register_subsystem(NavmeshBuilder::default()),
    });

    // It works on after an edit, when nothing else changes. Nothing is handed
    // to the renderer: this is how content asks a host for more steps.
    p.add(ScenePayloadRegistration {
        origin: p.origin(),
        key: NavmeshBuilder::NAME,
        publish: |_, _| None,
        settling: build::needs_steps,
    });

    // The Navigation mode and what it draws on the level.
    p.add(ToolModeRegistration {
        origin: p.origin(),
        id: "npcs.navigation",
        order: 30,
        make: || Box::new(NavigationMode),
    });
    p.add(EditorLinesRegistration {
        origin: p.origin(),
        name: "npcs.navigation",
        new: |_| Box::new(NavigationOverlay::default()),
    });

    p.add(EditorLinesRegistration {
        origin: p.origin(),
        name: "npcs.selected",
        new: |_| Box::new(SelectedOverlay::default()),
    });

    // Reading and writing the project's navigation types with the asset tools.
    p.add(npcs_editor::types_assistant::format(p.origin()));

    p.add(AiToolNamespace {
        origin: p.origin(),
        namespace: ai_tools::AI_TOOL_NAMESPACE,
    });

    p.add(CreateEntry {
        origin: p.origin(),
        id: "npc",
        menu_label: Some(create::npc_label),
        environment_label: None,
        quick_add: None,
        offered: None,
        order: 50,
        create: create::npc,
    });
    p.add(CreateEntry {
        origin: p.origin(),
        id: "npc_guard",
        menu_label: Some(create::guard_label),
        environment_label: None,
        quick_add: None,
        offered: None,
        order: 51,
        create: create::guard,
    });

    // `.behavior` files and navmeshes.
    p.add(PluginEditorProvider {
        origin: p.origin(),
        id: PROVIDER,
        create: || Arc::new(BehaviorProvider),
    });

    // A game played in the editor compiles its task graphs as it reads them.
    p.add(GraphCompiler {
        origin: p.origin(),
        compile: graphs::compile_for_play,
    });

    // A saved level has its tiles beside it, for the game to read.
    p.add(SaveHook {
        origin: p.origin(),
        id: "npcs.navmesh",
        before_save: |scene, _level| {
            build::save(&mut scene.write().world);
        },
    });
    p.add(UnsavedEdits {
        origin: p.origin(),
        id: "npcs.navmesh",
        pending: |scene| build::has_unsaved(&scene.write().world).then_some("navmesh"),
    });
}
