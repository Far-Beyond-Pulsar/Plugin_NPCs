//! The `.behavior` file: a tree, its memory and its task graphs, as JSON.
//!
//! Everything is referred to by id, so a rename touches one line. The tree
//! has no positions: they follow from its structure. Fields and node kinds
//! this build does not know are kept and written back, and keys are written
//! sorted, so a save changes only what an author changed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The version this build writes. A newer file is refused, never overwritten.
pub const VERSION: u32 = 1;

pub const EXTENSION: &str = "behavior";

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("not a behavior: {0}")]
    Json(#[from] serde_json::Error),
    #[error("saved by a newer version of the engine (file version {0}, this one knows {VERSION})")]
    Newer(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Behavior {
    pub version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<MemoryValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskGraph>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default)]
    pub nodes: BTreeMap<String, Node>,
    /// Tests of what it chooses ([`crate::cases`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<Case>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Given these memory values, expect this choice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// By memory id, in place of the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, Value>,
    /// The cards expected to run with nothing under them running.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<String>,
    /// The actions of the plans expected, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Something the NPC knows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryValue {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub value_type: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Set on each NPC in the level.
    #[serde(default, skip_serializing_if = "is_false")]
    pub per_npc: bool,
    /// The senses keep it, so no graph has to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filled_by: Option<FilledBy>,
    /// The level, a script or another graph sets it, which nothing here shows.
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_outside: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What can fill a memory value, by its name in the file: who is seen, the
/// last sound heard, whoever did harm last, the nearest object with a
/// component. Each fills an object, a position or a yes or no.
pub const SENSES: [&str; 4] = ["seen", "heard", "attacker", NEAREST];

/// The sense that finds the nearest object with a component of a class.
pub const NEAREST: &str = "nearest";
/// How far it looks, metres, when the file does not say.
pub const NEAREST_WITHIN: f64 = 30.0;

impl ValueType {
    pub fn can_be_sensed(self) -> bool {
        matches!(self, Self::Object | Self::Position | Self::YesNo)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FilledBy {
    pub sense: String,
    /// For [`NEAREST`]: the class of the component looked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// For [`NEAREST`]: how far it looks, metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What a memory value or a parameter holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    #[default]
    Number,
    Integer,
    YesNo,
    Text,
    Object,
    Position,
}

/// A custom task or condition: a Blueprint graph of this behavior.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskGraph {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: GraphKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    /// Variables private to one run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<Param>,
    /// The graph in the format Blueprint classes save.
    #[serde(default)]
    pub graph: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphKind {
    #[default]
    Task,
    Condition,
}

/// A parameter of a task graph, declared on its input node.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub value_type: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A card of the tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// In the order they are tried.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    /// What its kind asks for ([`crate::kinds`]), by field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, Input>,
    /// It runs only if all of these hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Limits::is_none")]
    pub limits: Limits,
    /// Task graphs run now and then for as long as this card does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub meanwhile: Vec<Meanwhile>,
    /// A Plan card's goals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<Goal>,
    /// What the planner knows of a card under a Plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionData>,
    /// Its chance under a Pick One, next to its neighbours'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    /// What it is worth under a Best Score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<Score>,
    /// The task graph a `graph` node runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// What this card gives the task's parameters, by parameter id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Input>,
    /// The Task a `use` card stands for; `file.behavior#id` for a shared one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// The parameters of a `compound` card, a Task of a Task Network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_params: Vec<Param>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What a child of a Best Score is worth: a value read through a curve.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub value: Input,
    /// Points from value to score, in the order of the value
    /// ([`crate::score`]); none leaves the value as it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curve: Vec<[f64; 2]>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Something a Plan card is to make true.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The higher wins; equal ones go by their order.
    #[serde(default)]
    pub priority: Input,
    /// Comparisons for whether it applies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<Condition>,
    /// Comparisons that are to become true.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wants: Vec<Condition>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What the planner knows of an action besides its conditions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionData {
    #[serde(default = "one")]
    pub cost: u32,
    /// Its cost grows with the way to this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<NearCost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for ActionData {
    fn default() -> Self {
        Self {
            cost: 1,
            near: None,
            effects: Vec::new(),
            extra: Map::new(),
        }
    }
}

fn one() -> u32 {
    1
}

/// Cost per metre of an action whose file gives none.
pub const PER_METRE: f64 = 0.1;
/// Seconds an expected effect has to come true in, when the file says none.
pub const EXPECTED_WITHIN: f64 = 0.5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NearCost {
    /// A memory value that holds an object or a position.
    pub value: String,
    #[serde(default = "per_metre")]
    pub per_metre: f64,
}

fn per_metre() -> f64 {
    PER_METRE
}

/// What an action is expected to change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// The memory value.
    pub value: String,
    #[serde(rename = "do", default)]
    pub does: Does,
    /// What it is set to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Value>,
    /// Who makes it so.
    #[serde(rename = "as", default)]
    pub made: Made,
    /// Seconds an expected one has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<f64>,
    #[serde(default)]
    pub keep: Keep,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Does {
    #[default]
    Set,
    Clear,
    /// It will hold something, nobody knows what.
    Fill,
    /// A whole number grows by `to`, or shrinks. Only a Task Network counts.
    Add,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Made {
    /// The planner writes it when the task succeeds.
    #[default]
    Written,
    /// Something else has to make it true in time, or the action failed.
    Expected,
    /// Nothing checks it; the NPC plans again from what is true.
    Hoped,
}

/// How long a written value stays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Keep {
    #[default]
    Memory,
    /// Back to its default when the plan ends or is thrown away.
    Plan,
}

/// "Runs only if": a memory value compared, or a condition graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    /// The memory value looked at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default)]
    pub is: Is,
    /// What it is compared with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub than: Option<Input>,
    /// The condition graph asked, in place of a memory value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Input>,
    #[serde(default, skip_serializing_if = "OnChange::is_nothing")]
    pub on_change: OnChange,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Is {
    #[default]
    Set,
    NotSet,
    Equal,
    NotEqual,
    More,
    Less,
}

/// What happens when a condition changes while the tree runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnChange {
    #[default]
    Nothing,
    /// This branch stops when it no longer holds.
    Stop,
    /// This branch takes over from those below it when it comes to hold.
    TakeOver,
    Both,
}

impl OnChange {
    fn is_nothing(&self) -> bool {
        *self == Self::Nothing
    }

    pub fn stops(self) -> bool {
        matches!(self, Self::Stop | Self::Both)
    }

    pub fn takes_over(self) -> bool {
        matches!(self, Self::TakeOver | Self::Both)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// Seconds after it ends before it may run again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<f64>,
    /// Seconds after which it is stopped and has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit: Option<f64>,
    /// How many times it runs in a row while it succeeds; 0 is for ever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ignore_failure: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Limits {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meanwhile {
    /// The task graph.
    pub task: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Input>,
    /// Seconds from one start to the next.
    #[serde(default = "half_a_second")]
    pub every: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn half_a_second() -> f64 {
    0.5
}

/// A field of a card: a memory value, or the value itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Input {
    Memory(FromMemory),
    Fixed(Value),
}

impl Default for Input {
    fn default() -> Self {
        Self::Fixed(Value::from(0))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FromMemory {
    pub memory: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Behavior {
    pub fn load(text: &str) -> Result<Self, LoadError> {
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        // Read first and alone: a newer file may not parse as this version.
        let header: Header = serde_json::from_str(text)?;
        if header.version > VERSION {
            return Err(LoadError::Newer(header.version));
        }
        Ok(serde_json::from_str(text)?)
    }

    pub fn save(&self) -> String {
        let mut text = serde_json::to_value(self)
            .and_then(|sorted| serde_json::to_string_pretty(&sorted))
            .expect("a behavior is plain data");
        text.push('\n');
        text
    }

    pub fn task(&self, id: &str) -> Option<&TaskGraph> {
        self.tasks.iter().find(|task| task.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_things_survive_a_save() {
        let text = r#"{
            "version": 1, "id": "b", "from_a_plugin": {"a": 1},
            "memory": [{"id": "m1", "name": "Target", "type": "object", "filled_by": {"sense": "seen", "team": 2}}],
            "root": "n1",
            "nodes": {"n1": {"kind": "dance", "steps": 4, "limits": {"cooldown": 1.5, "x": 1},
                "conditions": [{"value": "m1", "is": "not_set", "on_change": "take_over", "y": 2}], "params": {"p": {"memory": "m1"}, "q": {"x": 1}}}}
        }"#;
        let behavior = Behavior::load(text).unwrap();
        let node = &behavior.nodes["n1"];
        assert_eq!(
            node.params["p"],
            Input::Memory(FromMemory {
                memory: "m1".into()
            })
        );
        assert!(matches!(node.params["q"], Input::Fixed(_)));
        let saved = behavior.save();
        let (before, after): (Value, Value) = (
            serde_json::from_str(text).unwrap(),
            serde_json::from_str(&saved).unwrap(),
        );
        assert_eq!(before, after);
        assert_eq!(Behavior::load(&saved).unwrap().save(), saved);
    }

    #[test]
    fn a_newer_file_is_refused() {
        let newer = r#"{"version": 2, "nodes": "something else"}"#;
        assert!(matches!(Behavior::load(newer), Err(LoadError::Newer(2))));
    }
}
