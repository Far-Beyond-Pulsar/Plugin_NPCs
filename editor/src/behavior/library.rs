//! The project's behaviors, for their graphs: read off the frame when a
//! behavior is opened or saved, and shared by the open editors.

use std::path::Path;
use std::sync::{Arc, LazyLock, RwLock};

use npcs_behavior::document::Behavior;
use npcs_behavior::library::Library;

static CURRENT: LazyLock<RwLock<Arc<Library>>> = LazyLock::new(Default::default);

/// As it was last read.
pub(super) fn current() -> Arc<Library> {
    CURRENT
        .read()
        .unwrap_or_else(|held| held.into_inner())
        .clone()
}

/// Read every behavior under `root`. Not on the UI thread.
pub(super) fn read(root: &Path) -> Arc<Library> {
    let files = engine_fs::virtual_fs::find_by_extension(root, "behavior");
    let mut all: Vec<(String, Behavior)> = files
        .into_iter()
        .filter_map(|path| {
            let behavior = super::editor::load(&path).ok()?;
            let own = path.strip_prefix(root).unwrap_or(&path);
            let own = own.to_string_lossy().replace('\\', "/");
            // What is derived or thrown away is not the project's.
            (!own.starts_with('.')).then_some((own, behavior))
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let library = Arc::new(Library(all));
    *CURRENT.write().unwrap_or_else(|held| held.into_inner()) = library.clone();
    library
}
