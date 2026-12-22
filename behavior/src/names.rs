//! The names a task graph and the game that runs it agree on.

pub const INPUT_NODE: &str = "npc_task_input";
pub const FINISH_NODE: &str = "npc_finish_task";

/// Execution outputs of the input node.
pub const START_PIN: &str = "start";
pub const STOPPED_PIN: &str = "stopped_early";
/// The input node's output for the object that runs the tree.
pub const NPC_PIN: &str = "npc";
/// The finish node's input.
pub const SUCCEEDED_PIN: &str = "succeeded";

/// The exported function that runs when another branch takes over. It may
/// not wait: the task is gone when it returns.
pub const STOPPED_FUNCTION: &str = "on_npc_stopped_early";
/// Set by the finish node; the runtime reads both.
pub const FINISHED_VARIABLE: &str = "__npc_finished";
pub const SUCCEEDED_VARIABLE: &str = "__npc_succeeded";

/// The object that runs the tree; set when the task starts, like a parameter.
pub const NPC_VARIABLE: &str = "__npc_self";

/// The output pin of a parameter on the input node.
pub fn param_pin(id: &str) -> String {
    format!("param_{id}")
}

/// The variable a parameter arrives in. Named by id, so it survives a rename.
pub fn param_variable(id: &str) -> String {
    format!("__npc_param_{id}")
}
