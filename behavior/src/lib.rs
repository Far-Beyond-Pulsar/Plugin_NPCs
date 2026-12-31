//! Behaviors: the tree an NPC runs, what it remembers and the task graphs
//! that belong to it.
//!
//! - [`cases`]: the tests saved in a behavior;
//! - [`document`]: the `.behavior` file;
//! - [`kinds`]: what a card can be;
//! - [`htn`]: the search of a Task Network;
//! - [`edit`]: changing a behavior and showing it, for the editor;
//! - [`names`]: what a task graph and the game that runs it agree on;
//! - [`tree`]: a file as every NPC that runs it shares it;
//! - [`runner`]: one NPC running it;
//! - [`mix`]: a quick hasher for what is looked up as NPCs decide;
//! - [`score`]: what a child of a Best Score card is worth;
//! - [`why`]: what it decided, in words;
//! - `task_graph` (feature `compile`): a task's graph as the Blueprint
//!   compiler takes it, and `task_edit`, changing it.

pub mod cases;
pub mod document;
pub mod edit;
pub mod htn;
pub mod kinds;
pub mod library;
pub mod mix;
pub mod names;
pub mod plan;
pub mod runner;
pub mod score;
#[cfg(feature = "compile")]
pub mod task_edit;
#[cfg(feature = "compile")]
pub mod task_graph;
pub mod tree;
pub mod why;
