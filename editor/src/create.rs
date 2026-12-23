//! The Create menu's NPCs.

use npcs_component::presets::{self, Preset};
use pulsar_scenedb::World;
use rust_i18n::t;
use ui_level_editor::LevelEditorState;
use ui_level_editor::commands::{CommandResult, SceneCommand, execute_command};
use ui_level_editor::extend::ExtensionCommand;

/// Adds one with all it needs in the middle of the level, as one undo step.
/// The editor moves it to where it was asked for.
struct AddNpc(Preset);

impl ExtensionCommand for AddNpc {
    fn label(&self) -> String {
        label_of(self.0)
    }

    fn scope(&self, _world: &World) -> Vec<String> {
        Vec::new()
    }

    fn apply(self: Box<Self>, state: &mut LevelEditorState) -> CommandResult {
        let added = presets::add(&mut state.scene.world_mut(), self.0, [0.0; 3]);
        let ids = match added {
            Ok(ids) => ids,
            Err(error) => {
                tracing::error!("Could not add the NPC: {error}");
                return CommandResult::noop("The NPC could not be added");
            }
        };
        state.scene.select_object(ids.first().cloned());
        state.scene.pending_selection_sync = true;
        state.scene.bump_revision(true);
        CommandResult::ok(ids)
    }

    fn describe(&self) -> String {
        format!("AddNpc({:?})", self.0)
    }
}

fn label_of(preset: Preset) -> String {
    match preset {
        Preset::Npc => t!("Npcs.Create"),
        Preset::Guard => t!("Npcs.CreateGuard"),
    }
    .to_string()
}

fn create(state: &mut LevelEditorState, preset: Preset) -> CommandResult {
    execute_command(state, SceneCommand::Extension(Box::new(AddNpc(preset))))
}

pub fn npc(state: &mut LevelEditorState) -> CommandResult {
    create(state, Preset::Npc)
}

pub fn npc_label() -> String {
    label_of(Preset::Npc)
}

pub fn guard(state: &mut LevelEditorState) -> CommandResult {
    create(state, Preset::Guard)
}

pub fn guard_label() -> String {
    label_of(Preset::Guard)
}
