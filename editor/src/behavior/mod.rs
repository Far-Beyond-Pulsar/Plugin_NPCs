//! The behavior editor: a `.behavior` file as a tree that arranges itself.
//!
//! The document is the [`Behavior`](npcs_behavior::document::Behavior)
//! ([`editor`]). The canvas shows a graph made from it and hands back what was
//! done to that graph ([`canvas`]); the panels beside it are [`memory`] and
//! [`properties`], laid out by [`view`]. A task graph of the behavior is shown
//! in the tree's place ([`tasks`], [`graphs`]). An NPC of the open level can be
//! watched running it ([`watch`]), and many recorded to be gone through
//! afterwards (`record`).

pub mod canvas;
pub mod editor;
pub mod graphs;
mod library;
pub mod memory;
pub mod properties;
mod record;
pub mod tasks;
pub mod view;
pub mod watch;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use ui::dock::PanelView;

use npcs_behavior::document::{Behavior, EXTENSION, Node};
use npcs_behavior::{edit, kinds};
use npcs_component::types::NavTypes;

use crate::types::TypesEditor;

/// `english`, a title the behavior model keeps, as the editor shows it
/// (`locales/`, keyed by the English text).
pub(crate) fn shown(english: &str) -> String {
    crate::_rust_i18n_try_translate(&rust_i18n::locale(), english)
        .map_or_else(|| english.to_owned(), |text| text.into_owned())
}

/// What a card is, translated. A task graph keeps its author's name.
pub(crate) fn kind_shown(behavior: &Behavior, node: &Node) -> String {
    let title = edit::kind_title(behavior, node);
    if node.kind == kinds::GRAPH {
        title
    } else if let Some(task) = title
        .strip_prefix("Do ")
        .filter(|_| node.kind == kinds::USE)
    {
        // The name of the Task is its author's.
        format!("{} {task}", shown("Do"))
    } else {
        shown(&title)
    }
}

/// A card's title: its author's name for it, or what it is.
pub(crate) fn title_shown(behavior: &Behavior, node: &Node) -> String {
    if node.name.is_empty() {
        kind_shown(behavior, node)
    } else {
        node.name.clone()
    }
}

pub const PROVIDER: &str = "pulsar.npcs.behavior";
const EDITOR: &str = "behavior-editor";
const FILE_TYPE: &str = "behavior";
const TYPES_EDITOR: &str = "navigation-types-editor";
const TYPES_FILE: &str = "navtypes";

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
            FileTypeDefinition {
                id: FileTypeId::new(TYPES_FILE),
                extension: "navtypes".to_owned(),
                display_name: t!("Npcs.Types.Title").to_string(),
                icon: ui::IconName::Walking,
                color: gpui::rgb(0xFA_CC15).into(),
                structure: FileStructure::Standalone,
                default_content: serde_json::to_value(NavTypes::default()).unwrap_or_default(),
                // One in a project, made from the Navigation panel.
                creation_directory: None,
                cook: graphs::cook_types,
                categories: Vec::new(),
            },
        ]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![
            EditorMetadata {
                id: EditorId::new(EDITOR),
                display_name: t!("Npcs.Behavior.Editor").to_string(),
                supported_file_types: vec![FileTypeId::new(FILE_TYPE)],
            },
            EditorMetadata {
                id: EditorId::new(TYPES_EDITOR),
                display_name: t!("Npcs.Types.Title").to_string(),
                supported_file_types: vec![FileTypeId::new(TYPES_FILE)],
            },
        ]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        [EDITOR, TYPES_EDITOR].contains(&editor_id.as_str())
    }

    fn create_editor(
        &self,
        file: PathBuf,
        context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let undo = context.services.undo.clone();
        if file.extension().is_some_and(|ending| ending == "navtypes") {
            let editor = cx.new(|cx| TypesEditor::open(file, cx));
            editor.update(cx, |editor, _| editor.set_undo_service(&undo));
            return Ok(Arc::new(editor));
        }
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
