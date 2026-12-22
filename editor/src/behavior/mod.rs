//! The behavior editor: a `.behavior` file as a tree that arranges itself.
//!
//! The document is the [`Behavior`](npcs_behavior::document::Behavior)
//! ([`editor`]). The canvas shows a graph made from it and hands back what was
//! done to that graph ([`canvas`]); the panels beside it are [`memory`] and
//! [`properties`], laid out by [`view`]. A task graph of the behavior is shown
//! in the tree's place ([`tasks`], [`graphs`]).

pub mod canvas;
pub mod editor;
pub mod graphs;
pub mod memory;
pub mod properties;
pub mod tasks;
pub mod view;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use ui::dock::PanelView;

use npcs_behavior::document::EXTENSION;

pub const PROVIDER: &str = "pulsar.npcs.behavior";
const EDITOR: &str = "behavior-editor";
const FILE_TYPE: &str = "behavior";

pub struct BehaviorProvider;

impl BuiltinEditorProvider for BehaviorProvider {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![
            FileTypeDefinition {
                id: FileTypeId::new(FILE_TYPE),
                extension: EXTENSION.to_owned(),
                display_name: t!("Npcs.Behavior.FileType").to_string(),
                icon: ui::IconName::Brain,
                color: gpui::rgb(0x2D_D4BF).into(),
                structure: FileStructure::Standalone,
                default_content: new_behavior(),
                creation_directory: None,
                cook: graphs::cook,
                categories: vec!["NPCs".to_owned()],
            },
            FileTypeDefinition {
                id: FileTypeId::new("navmesh"),
                extension: "navmesh".to_owned(),
                display_name: t!("Npcs.Navigation.Navmesh").to_string(),
                icon: ui::IconName::Map,
                color: gpui::rgb(0x4A_DE80).into(),
                structure: FileStructure::Standalone,
                // The editor writes it with the level.
                default_content: serde_json::Value::String(String::new()),
                creation_directory: None,
                cook: graphs::cook_navmesh,
                categories: Vec::new(),
            },
        ]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR),
            display_name: t!("Npcs.Behavior.Editor").to_string(),
            supported_file_types: vec![FileTypeId::new(FILE_TYPE)],
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR
    }

    fn create_editor(
        &self,
        file: PathBuf,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let undo = context.services.undo.clone();
        let editor = cx.new(|cx| editor::BehaviorEditor::open(file, window, cx));
        editor.update(cx, |editor, _| editor.set_undo_service(&undo));
        Ok(Arc::new(editor))
    }
}

/// A new behavior tries things from the top, and waits when there is nothing
/// to do.
fn new_behavior() -> serde_json::Value {
    serde_json::json!({
        "version": npcs_behavior::document::VERSION,
        "root": "n1",
        "nodes": {
            "n1": { "kind": "selector", "children": ["n2"] },
            "n2": { "kind": "wait", "settings": { "seconds": 2.0, "vary": 0.5 } },
        },
    })
}
