//! The project's library of task graphs: every behavior's tasks and
//! conditions, which any other behavior can run without a copy. A card names
//! one as `<behavior file>#<id>`, and runs it as that file has it now.

use crate::document::{Behavior, Node, TaskGraph};
use crate::{edit, kinds};

const EXTENSION: &str = ".behavior";

/// How a card names the graph `id` of the behavior `file`.
pub fn reference(file: &str, id: &str) -> String {
    format!("{file}#{id}")
}

/// The file and the id that `graph` names, when it is another behavior's.
pub fn split(graph: &str) -> Option<(&str, &str)> {
    let (file, id) = graph.rsplit_once('#')?;
    file.ends_with(EXTENSION).then_some((file, id))
}

/// What to call a graph of another behavior where that file is not at hand.
pub fn placeholder(graph: &str) -> Option<String> {
    let (file, _) = split(graph)?;
    Some(format!("A graph of {}", stem(file)))
}

/// The name of a behavior file without its folder and its ending.
pub fn stem(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or(file);
    name.trim_end_matches(EXTENSION)
}

/// Behaviors by their file, for their graphs.
#[derive(Default)]
pub struct Library(pub Vec<(String, Behavior)>);

impl Library {
    /// The graph that a card of `own` names.
    pub fn task<'a>(&'a self, own: &'a Behavior, graph: &str) -> Option<&'a TaskGraph> {
        match split(graph) {
            None => own.task(graph),
            Some((file, id)) => {
                let mut all = self.0.iter();
                all.find(|(known, _)| known == file)?.1.task(id)
            }
        }
    }

    /// Every graph but those of the behavior `own`, as cards name them.
    pub fn others<'a>(&'a self, own: &'a str) -> impl Iterator<Item = (String, &'a TaskGraph)> {
        let files = self.0.iter().filter(move |(file, _)| file != own);
        files.flat_map(|(file, behavior)| {
            let graphs = behavior.tasks.iter();
            graphs.map(move |graph| (reference(file, &graph.id), graph))
        })
    }

    /// The Task of a Task Network that a Do card of `own` names.
    pub fn network_task<'a>(&'a self, own: &'a Behavior, of: &str) -> Option<&'a Node> {
        let (behavior, id) = match split(of) {
            None => (own, of),
            Some((file, id)) => (&self.0.iter().find(|(known, _)| known == file)?.1, id),
        };
        behavior
            .nodes
            .get(id)
            .filter(|node| node.kind == kinds::COMPOUND)
    }

    /// Every such Task but those of the behavior `own`, as Do cards name them.
    pub fn other_network_tasks<'a>(
        &'a self,
        own: &'a str,
    ) -> impl Iterator<Item = (String, &'a Node)> {
        let files = self.0.iter().filter(move |(file, _)| file != own);
        files.flat_map(|(file, behavior)| {
            edit::tasks(behavior).map(move |(id, node)| (reference(file, id), node))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_behavior_file_is_another() {
        assert_eq!(split("a/Lib.behavior#t1"), Some(("a/Lib.behavior", "t1")));
        assert_eq!(split("t1"), None);
        assert_eq!(split("odd#t1"), None);
        let named = placeholder("a/Lib.behavior#t1");
        assert_eq!(named.as_deref(), Some("A graph of Lib"));
    }
}
