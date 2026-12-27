//! The plugin's folder, `plugins/NPCs/`: behaviors ready to use, served
//! read-only from the files embedded here. An NPC runs one as it is; a copy in
//! the project is its owner's to change.

use std::sync::Arc;

use engine_fs::{FolderSource, InGame, MemoryFolder, PluginFolder};

/// Each path is where the file sits in the plugin's folder.
pub const FILES: &[engine_fs::EmbeddedFile] = engine_fs::embedded_files!("assets":
    "behaviors/Wander.behavior",
    "behaviors/Patrol.behavior",
    "behaviors/Guard.behavior",
    "behaviors/ArmedGuard.behavior",
    "behaviors/Chase.behavior",
    "behaviors/Flee.behavior",
);

fn open(folder: PluginFolder) -> Arc<dyn FolderSource> {
    Arc::new(MemoryFolder::with_files(folder, FILES))
}

pub(crate) fn provider(origin: &'static str) -> engine_fs::FileProvider {
    engine_fs::FileProvider {
        origin,
        open,
        // The packager takes a snapshot of the folder for the game.
        in_game: InGame::Snapshot,
    }
}

#[cfg(test)]
mod tests {
    use npcs_component::npcs_behavior::cases;
    use npcs_component::npcs_behavior::document::Behavior;
    use npcs_component::npcs_behavior::tree;

    use super::*;

    #[test]
    fn every_behavior_runs_as_it_is() {
        for file in FILES {
            // A Windows checkout may have CRLF line ends; the editor writes LF.
            let text = std::str::from_utf8(file.bytes)
                .unwrap()
                .replace("\r\n", "\n");
            let behavior = Behavior::load(&text).unwrap();
            let (tree, problems) = tree::build(file.path, &behavior, &|_| None);
            assert!(
                tree.is_some() && problems.is_empty(),
                "{}: {problems:?}",
                file.path
            );
            assert_eq!(cases::run(file.path, &behavior, &|_| None), Ok(()));
            assert_eq!(
                behavior.save(),
                text,
                "{} is not as the editor writes it",
                file.path
            );
        }
    }
}
