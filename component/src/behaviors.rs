//! The behaviors a level's NPCs run, read and checked once and shared.
//!
//! Files are read on a worker; whoever needs one asks every frame until it is
//! there.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use npcs_behavior::document::Behavior;
use npcs_behavior::tree::{self, Tree};
use parking_lot::Mutex;

use crate::controller::Sought;
use crate::costs::Costs;
use crate::scripts::{self, Module};
use crate::senses::nearest;

/// A behavior that can be run, or why it cannot.
pub type Outcome = Result<Arc<Tree>, String>;

struct Read {
    outcome: Outcome,
    /// Its compiled graphs.
    modules: Vec<Module>,
    /// Every file it is made of, itself included.
    files: BTreeSet<String>,
}

enum Entry {
    Reading(Mutex<Receiver<Read>>),
    Known {
        outcome: Outcome,
        files: BTreeSet<String>,
    },
}

/// By project-relative path.
#[derive(Default)]
pub struct Behaviors {
    known: HashMap<String, Entry>,
    /// Moves when a file is read anew: an NPC compares it to see that its
    /// tree is no longer the file's.
    revision: u64,
    /// Read, and not yet handed to the script runtime.
    modules: Vec<Module>,
    /// Seconds the level's NPCs have been deciding.
    pub clock: f64,
    pub frame: u64,
    /// The objects the `nearest` sense chooses among.
    pub near: nearest::Index,
    /// What was found of it and is not known to its NPC yet.
    pub(crate) sought: Sought,
    /// What deciding costs.
    pub costs: Costs,
}

impl Behaviors {
    /// Compiled graphs of the behaviors read since this was last asked.
    pub fn modules(&mut self) -> Vec<Module> {
        std::mem::take(&mut self.modules)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The behavior in `file`; nothing while it is being read.
    pub fn get(&mut self, file: &str) -> Option<Outcome> {
        let entry = self.known.entry(file.to_owned()).or_insert_with(|| {
            let (send, receive) = channel();
            let (root, file) = (
                engine_state::get_project_path().map(PathBuf::from),
                file.to_owned(),
            );
            rayon::spawn(move || _ = send.send(read(root.as_deref(), &file)));
            Entry::Reading(Mutex::new(receive))
        });
        if let Entry::Reading(receive) = entry {
            let read = match receive.get_mut().try_recv() {
                Ok(read) => read,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Read {
                    outcome: Err("reading it stopped half way".into()),
                    modules: Vec::new(),
                    files: BTreeSet::from([file.to_owned()]),
                },
            };
            self.modules.extend(read.modules);
            *entry = Entry::Known {
                outcome: read.outcome,
                files: read.files,
            };
        }
        match entry {
            Entry::Known { outcome, .. } => Some(outcome.clone()),
            Entry::Reading(_) => None,
        }
    }

    /// The file at `path` changed: what is made of it is read again.
    pub fn changed(&mut self, path: &Path) -> usize {
        let before = self.known.len();
        let root = engine_state::get_project_path()
            .map(PathBuf::from)
            .unwrap_or_default();
        let is_it = |file: &String| path == root.join(file) || path == Path::new(file);
        self.known.retain(|file, entry| match entry {
            Entry::Known { files, .. } => !files.iter().any(is_it),
            Entry::Reading(_) => !is_it(file),
        });
        let gone = before - self.known.len();
        self.revision += u64::from(gone > 0);
        gone
    }
}

/// What a packaged game calls `file`, when a script names it as the project
/// does: there, everything is under `assets/`.
fn shipped(root: Option<&Path>, file: &str) -> Option<String> {
    let there = format!("assets/{file}");
    let root = root?;
    let is_file = |file: &str| engine_fs::virtual_fs::is_file(&root.join(file));
    (!is_file(file) && is_file(&there)).then_some(there)
}

fn read(root: Option<&Path>, file: &str) -> Read {
    let shipped = shipped(root, file);
    let asked = file;
    let file = shipped.as_deref().unwrap_or(file);
    let files = std::cell::RefCell::new(BTreeSet::from([asked.to_owned(), file.to_owned()]));
    let load = |file: &str| -> Result<Behavior, String> {
        files.borrow_mut().insert(file.to_owned());
        let path = root.map_or_else(|| PathBuf::from(file), |root| root.join(file));
        let bytes = engine_fs::virtual_fs::read_file(&path).map_err(|error| error.to_string())?;
        Behavior::load(&String::from_utf8_lossy(&bytes)).map_err(|error| error.to_string())
    };
    let outcome = load(file).and_then(|behavior| {
        let open = |other: &str| {
            load(other)
                .inspect_err(|error| tracing::warn!("{other}: {error}"))
                .ok()
        };
        let (tree, problems) = tree::build(file, &behavior, &open);
        for problem in &problems {
            tracing::warn!(
                "{file}, card {}: {}",
                problem.node.as_deref().unwrap_or("-"),
                problem.message
            );
        }
        let first = problems
            .iter()
            .find(|problem| !problem.harmless)
            .map(|problem| problem.message.clone());
        tree.map(Arc::new).ok_or_else(|| first.unwrap_or_default())
    });
    let mut modules = Vec::new();
    if let (Ok(tree), Some(root)) = (&outcome, root) {
        for graph in scripts::graphs(tree) {
            let behavior = load(&graph.behavior).ok();
            let task = behavior
                .as_ref()
                .and_then(|behavior| behavior.task(&graph.task));
            match scripts::module(root, graph, task) {
                Ok(module) => modules.push(module),
                Err(why) => tracing::error!(
                    "{file}: the graph `{}` cannot run, so it fails: {why}",
                    task.map_or(&graph.task, |task| &task.name)
                ),
            }
        }
    }
    Read {
        outcome,
        modules,
        files: files.into_inner(),
    }
}
