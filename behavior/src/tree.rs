//! A behavior as it runs: checked, flat, and shared by every NPC that runs
//! it.
//!
//! Cards are numbered depth first, so a branch is a range and a card further
//! down has a higher number. Run Behavior is taken apart here: the other
//! behavior's cards become part of this tree, with memory of their own.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use serde_json::Value as Json;

use crate::document::{
    Behavior, Condition, FromMemory, GraphKind, Input, Is, Limits, NEAREST, NEAREST_WITHIN, Node,
    OnChange, SENSES, ValueType,
};
use crate::kinds::{self, Group, Holds};
use crate::library;

mod network;
mod spec;
pub use network::{CACHED, Found, MethodSpec, NetworkSpec, StepSpec, TaskSpec, network};
pub use spec::{ActionSpec, Change, EffectSpec, Fact, GoalSpec, Leads, Outcome, PlanSpec, Tried};

/// What an NPC remembers, or gives a task.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    /// Not set.
    #[default]
    None,
    Number(f64),
    Integer(i64),
    YesNo(bool),
    Text(String),
    /// An object of the level, as its entity's bits.
    Object(u64),
    Position([f64; 3]),
}

impl Value {
    /// A value of `value_type` as files hold it; nothing for null and for
    /// what does not fit.
    pub fn read(value_type: ValueType, json: &Json) -> Self {
        let read = match value_type {
            ValueType::Number => json.as_f64().map(Self::Number),
            ValueType::Integer => json
                .as_i64()
                .or_else(|| json.as_f64().map(|n| n as i64))
                .map(Self::Integer),
            ValueType::YesNo => json.as_bool().map(Self::YesNo),
            ValueType::Text => json.as_str().map(|text| Self::Text(text.into())),
            ValueType::Object => json.as_u64().map(Self::Object),
            ValueType::Position => serde_json::from_value(json.clone())
                .ok()
                .map(Self::Position),
        };
        read.unwrap_or_default()
    }

    /// A value whose type nothing says.
    pub fn guess(json: &Json) -> Self {
        match json {
            Json::Bool(yes) => Self::YesNo(*yes),
            Json::Number(number) => Self::Number(number.as_f64().unwrap_or_default()),
            Json::String(text) => Self::Text(text.clone()),
            other => Self::read(ValueType::Position, other),
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            Self::Number(number) => Some(*number),
            Self::Integer(number) => Some(*number as f64),
            _ => None,
        }
    }

    pub fn is_set(&self) -> bool {
        *self != Self::None
    }

    fn same(&self, other: &Self) -> bool {
        self == other
            || self
                .number()
                .is_some_and(|number| Some(number) == other.number())
    }
}

/// `value` as the slot holds it: a whole number in a number, and back.
pub(crate) fn fit(value: Value, tree: &Tree, slot: usize) -> Value {
    match (tree.memory[slot].value_type, value) {
        (ValueType::Number, Value::Integer(number)) => Value::Number(number as f64),
        (ValueType::Integer, Value::Number(number)) => Value::Integer(number as i64),
        (_, value) => value,
    }
}

/// Something that keeps a behavior from running, or that its author should
/// know about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The card it is on.
    pub node: Option<String>,
    pub message: String,
    /// The behavior runs all the same.
    pub harmless: bool,
}

/// A task graph, by the file it is in and its id there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GraphRef {
    pub behavior: String,
    pub task: String,
}

/// Where a value comes from when it is needed.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Slot(usize),
    Fixed(Value),
}

/// By field or parameter id.
pub type Inputs = Vec<(String, Source)>;

#[derive(Clone, Debug)]
pub enum Test {
    Compare { slot: usize, is: Is, than: Source },
    Graph { graph: GraphRef, params: Inputs },
}

impl Test {
    /// For all but graphs, which the game has to be asked.
    pub fn compare(is: Is, value: &Value, than: &Value) -> bool {
        let order = || Some((value.number()?, than.number()?));
        match is {
            Is::Set => value.is_set(),
            Is::NotSet => !value.is_set(),
            Is::Equal => value.same(than),
            Is::NotEqual => !value.same(than),
            Is::More => order().is_some_and(|(value, than)| value > than),
            Is::Less => order().is_some_and(|(value, than)| value < than),
        }
    }
}

#[derive(Clone, Debug)]
pub enum What {
    Selector,
    Sequence,
    Together {
        first: bool,
    },
    PickOne {
        weights: Vec<f64>,
    },
    Wait,
    SetValue {
        slot: usize,
    },
    /// Another behavior's tree, its one child: its memory, and what of it
    /// this card fills in.
    Inner {
        memory: Range<usize>,
        given: Vec<(usize, Source)>,
    },
    /// The child worth most runs; another takes over when it is worth more
    /// than this much more.
    BestScore {
        margin: Source,
    },
    /// A Plan card: its children are its actions.
    Plan(std::sync::Arc<PlanSpec>),
    /// A Task Network card: its children are its steps, one for each step of
    /// [`NetworkSpec::steps`], in that order.
    Network {
        spec: std::sync::Arc<NetworkSpec>,
        takes_over: bool,
    },
    /// Something the game does.
    Task,
    Graph(GraphRef),
}

#[derive(Clone, Debug)]
pub struct Card {
    /// The id in its file; `n5/n1` is card `n1` of the behavior card `n5` runs.
    pub id: String,
    /// The name its author gave it, or its kind's.
    pub name: String,
    pub kind: String,
    pub what: What,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The number after its branch's last.
    pub end: usize,
    pub inputs: Inputs,
    pub tests: Vec<(Test, OnChange)>,
    pub limits: Limits,
    pub meanwhile: Vec<(GraphRef, Inputs, f64)>,
    /// What it is worth under a Best Score: a value and its curve.
    pub score: Option<(Source, Vec<[f64; 2]>)>,
}

#[derive(Clone, Debug)]
pub struct Slot {
    pub id: String,
    pub name: String,
    pub value_type: ValueType,
    pub default: Value,
    pub per_npc: bool,
    /// The sense that keeps it.
    pub sense: Option<String>,
    /// What the `nearest` sense looks for.
    pub near: Option<Near>,
}

/// The nearest object with a component of `class`, at most `within` metres off.
#[derive(Clone, Debug, PartialEq)]
pub struct Near {
    pub class: String,
    pub within: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub cards: Vec<Card>,
    pub memory: Vec<Slot>,
    /// How many of `memory` are the behavior's own, not of one it runs.
    pub own: usize,
    /// For each slot, the cards with a condition that watches it.
    pub watched: Vec<Vec<usize>>,
    /// For each slot, whether a plan writes it for as long as it lasts, so
    /// that it is not to be remembered beyond that.
    for_a_plan: Vec<bool>,
}

impl Tree {
    /// Whether a plan writes this value for as long as it lasts, so that it
    /// is not to be remembered beyond that.
    pub fn is_for_a_plan(&self, slot: usize) -> bool {
        self.for_a_plan[slot]
    }

    /// The slots [`is_for_a_plan`](Self::is_for_a_plan) is true of.
    fn mark_those_for_a_plan(&mut self) {
        self.for_a_plan = vec![false; self.memory.len()];
        for card in &self.cards {
            let effects: Vec<&EffectSpec> = match &card.what {
                What::Plan(plan) => {
                    let actions = plan.actions.iter();
                    actions.flat_map(|action| &action.effects).collect()
                }
                What::Network { spec, .. } => {
                    spec.steps.iter().flat_map(|step| &step.effects).collect()
                }
                _ => continue,
            };
            for effect in effects.iter().filter(|effect| effect.until_plan_ends) {
                self.for_a_plan[effect.slot] = true;
            }
        }
    }
}

/// How deep behaviors may run behaviors.
const DEPTH: usize = 8;

/// Check `behavior`, the file `name`, and lay it out. `open` gives the other
/// behaviors it runs, by file. A tree comes out unless something in the way
/// does.
pub fn build(
    name: &str,
    behavior: &Behavior,
    open: &dyn Fn(&str) -> Option<Behavior>,
) -> (Option<Tree>, Vec<Problem>) {
    let mut building = Building {
        tree: Tree::default(),
        problems: Vec::new(),
        open,
        files: vec![name.to_owned()],
        under_networks: HashSet::new(),
    };
    let slots = building.remember(behavior, "");
    building.tree.own = building.tree.memory.len();
    let file = File {
        behavior,
        slots: &slots,
        prefix: "",
    };
    match &behavior.root {
        Some(root) => {
            building.card(&file, root, None, &mut Vec::new());
        }
        None => building.problem(None, "the behavior is empty"),
    }
    let laid_out = building.tree.cards.iter().map(|card| card.id.clone());
    let laid_out: HashSet<String> = laid_out
        .chain(
            building
                .problems
                .iter()
                .filter_map(|problem| problem.node.clone()),
        )
        .chain(building.under_networks.iter().cloned())
        .collect();
    for id in behavior.nodes.keys().filter(|id| !laid_out.contains(*id)) {
        building.warn(id, "nothing leads to this card, so it never runs");
    }
    let Building {
        mut tree, problems, ..
    } = building;
    tree.mark_those_for_a_plan();
    tree.watched = vec![Vec::new(); tree.memory.len()];
    for (index, card) in tree.cards.iter().enumerate() {
        for (test, on_change) in &card.tests {
            let Test::Compare { slot, than, .. } = test else {
                continue;
            };
            if *on_change == OnChange::Nothing {
                continue;
            }
            let than = if let Source::Slot(than) = than {
                Some(*than)
            } else {
                None
            };
            for slot in std::iter::once(*slot).chain(than) {
                if tree.watched[slot].last() != Some(&index) {
                    tree.watched[slot].push(index);
                }
            }
        }
    }
    for (index, card) in tree.cards.iter().enumerate() {
        if !matches!(card.what, What::BestScore { .. }) {
            continue;
        }
        // Its scores, and whether its branches can run at all.
        for &child in &card.children {
            let child = &tree.cards[child];
            let score = child.score.iter().map(|(from, _)| from);
            let tests = child.tests.iter().filter_map(|(test, _)| match test {
                Test::Compare { slot, than, .. } => Some((*slot, than)),
                Test::Graph { .. } => None,
            });
            let slots = score
                .chain(tests.clone().map(|(_, than)| than))
                .filter_map(|from| match from {
                    Source::Slot(slot) => Some(*slot),
                    Source::Fixed(_) => None,
                });
            for slot in slots.chain(tests.clone().map(|(slot, _)| slot)) {
                if !tree.watched[slot].contains(&index) {
                    tree.watched[slot].push(index);
                }
            }
        }
    }
    for (index, card) in tree.cards.iter().enumerate() {
        let What::Network { spec, .. } = &card.what else {
            continue;
        };
        let expected = spec.steps.iter().flat_map(|step| &step.effects);
        let expected = expected
            .filter(|effect| effect.made == crate::document::Made::Expected)
            .map(|effect| effect.slot);
        for slot in spec.reads().into_iter().chain(expected) {
            if !tree.watched[slot].contains(&index) {
                tree.watched[slot].push(index);
            }
        }
    }
    for (index, card) in tree.cards.iter().enumerate() {
        let What::Plan(plan) = &card.what else {
            continue;
        };
        // What a step waits to see is looked at too, though no goal reads it.
        let expected = plan.actions.iter().flat_map(|action| &action.effects);
        let expected = expected
            .filter(|effect| effect.made == crate::document::Made::Expected)
            .map(|effect| effect.slot);
        for slot in plan.reads().into_iter().chain(expected) {
            if !tree.watched[slot].contains(&index) {
                tree.watched[slot].push(index);
            }
        }
    }
    let stands = problems.iter().all(|problem| problem.harmless);
    (stands.then_some(tree), problems)
}

struct File<'a> {
    behavior: &'a Behavior,
    slots: &'a HashMap<String, usize>,
    prefix: &'a str,
}

struct Building<'a> {
    tree: Tree,
    problems: Vec<Problem>,
    open: &'a dyn Fn(&str) -> Option<Behavior>,
    /// The behaviors being laid out, outermost first.
    files: Vec<String>,
    /// The cards a Task Network holds, which are not laid out one by one.
    under_networks: HashSet<String>,
}

impl Building<'_> {
    fn problem(&mut self, node: Option<&str>, message: impl Into<String>) {
        self.problems.push(Problem {
            node: node.map(Into::into),
            message: message.into(),
            harmless: false,
        });
    }

    fn warn(&mut self, node: &str, message: impl Into<String>) {
        self.problems.push(Problem {
            node: Some(node.into()),
            message: message.into(),
            harmless: true,
        });
    }

    fn remember(&mut self, behavior: &Behavior, prefix: &str) -> HashMap<String, usize> {
        let mut slots = HashMap::new();
        for value in &behavior.memory {
            if let Some(by) = &value.filled_by {
                if !SENSES.contains(&by.sense.as_str()) {
                    self.problem(
                        None,
                        format!(
                            "`{}` is filled by `{}`, which no NPC senses",
                            value.name, by.sense
                        ),
                    );
                } else if !value.value_type.can_be_sensed() {
                    self.problem(None, format!("`{}` is filled by a sense, so it holds an object, a position, or yes or no", value.name));
                }
            }
            let near = value
                .filled_by
                .as_ref()
                .filter(|by| by.sense == NEAREST)
                .and_then(|by| {
                    let class = by.class.as_deref().unwrap_or_default().trim();
                    let within = by.within.unwrap_or(NEAREST_WITHIN);
                    if class.is_empty() {
                        self.problem(
                            None,
                            format!(
                                "`{}` looks for the nearest of nothing: name a component",
                                value.name
                            ),
                        );
                        None
                    } else if !(within > 0.0) {
                        self.problem(None, format!("`{}` looks no distance at all", value.name));
                        None
                    } else {
                        Some(Near {
                            class: class.to_owned(),
                            within,
                        })
                    }
                });
            slots.insert(value.id.clone(), self.tree.memory.len());
            self.tree.memory.push(Slot {
                id: format!("{prefix}{}", value.id),
                name: value.name.clone(),
                value_type: value.value_type,
                default: value
                    .default
                    .as_ref()
                    .map(|json| Value::read(value.value_type, json))
                    .unwrap_or_default(),
                per_npc: value.per_npc,
                sense: value.filled_by.as_ref().map(|by| by.sense.clone()),
                near,
            });
        }
        slots
    }

    /// Lay out card `id` and what is under it; `above` are the cards over it.
    fn card(
        &mut self,
        file: &File,
        id: &str,
        parent: Option<usize>,
        above: &mut Vec<String>,
    ) -> Option<usize> {
        let full = format!("{}{id}", file.prefix);
        let Some(node) = file.behavior.nodes.get(id) else {
            self.problem(
                above.last().map(String::as_str),
                format!("the card `{id}` it leads to is gone"),
            );
            return None;
        };
        if above.contains(&full) {
            self.problem(Some(&full), "the branch leads back to itself");
            return None;
        }
        let kind = kinds::kind(&node.kind);
        if kind.is_none() && node.kind != kinds::GRAPH {
            self.problem(
                Some(&full),
                format!("nothing here knows how to run `{}`", node.kind),
            );
            return None;
        }
        let index = self.tree.cards.len();
        let task = node
            .task
            .as_deref()
            .and_then(|task| file.behavior.task(task))
            .filter(|task| task.kind == GraphKind::Task);
        self.tree.cards.push(Card {
            id: full.clone(),
            name: [
                node.name.as_str(),
                task.map_or("", |task| &task.name),
                kind.map_or("Task", |kind| kind.title),
            ]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default()
            .to_owned(),
            kind: node.kind.clone(),
            what: What::Task,
            parent,
            children: Vec::new(),
            end: index + 1,
            inputs: Vec::new(),
            tests: Vec::new(),
            limits: node.limits.clone(),
            meanwhile: Vec::new(),
            score: None,
        });
        self.tree.cards[index].inputs = self.settings(file, node, &full);
        self.tree.cards[index].tests = node
            .conditions
            .iter()
            .filter_map(|condition| self.condition(file, condition, &full, parent))
            .collect();
        self.tree.cards[index].score = node.score.as_ref().and_then(|score| {
            let from = self.input(file, &full, "Its score", &score.value, None)?;
            let mut curve = score.curve.clone();
            curve.sort_by(|a, b| a[0].total_cmp(&b[0]));
            Some((from, curve))
        });
        for side in &node.meanwhile {
            if let Some((graph, inputs)) =
                self.graph(file, &full, &side.task, &side.params, GraphKind::Task)
            {
                self.tree.cards[index]
                    .meanwhile
                    .push((graph, inputs, side.every.max(0.05)));
            }
        }
        above.push(full.clone());
        if matches!(
            node.kind.as_str(),
            kinds::COMPOUND | kinds::METHOD | kinds::USE
        ) {
            self.problem(Some(&full), "it belongs inside a Task Network");
        } else if node.kind == kinds::NETWORK {
            // Its steps are laid out from what the search knows of them.
        } else if kind.is_some_and(|kind| kind.group == Group::Order) {
            if node.children.is_empty() {
                self.warn(&full, "it has no branches, so it always fails");
            }
            for child in &node.children {
                if let Some(child) = self.card(file, child, Some(index), above) {
                    self.tree.cards[index].children.push(child);
                }
            }
        } else if !node.children.is_empty() {
            self.warn(&full, "a task has no branches; what is under it never runs");
        }
        let written = self.tree.cards[index]
            .inputs
            .iter()
            .find_map(|(id, from)| match from {
                Source::Slot(slot) if id == "value" => Some(*slot),
                _ => None,
            });
        let what = match node.kind.as_str() {
            "selector" => What::Selector,
            "sequence" => What::Sequence,
            "together" => What::Together {
                first: matches!(node.settings.get("until"), Some(Input::Fixed(Json::String(until))) if until == "first"),
            },
            "pick_one" => {
                let weight = |id: &String| {
                    file.behavior
                        .nodes
                        .get(id)
                        .and_then(|child| child.weight)
                        .unwrap_or(1.0)
                        .max(0.0)
                };
                What::PickOne {
                    weights: node
                        .children
                        .iter()
                        .filter(|id| file.behavior.nodes.contains_key(*id))
                        .map(weight)
                        .collect(),
                }
            }
            kinds::BEST_SCORE => {
                let unscored: Vec<String> = self.tree.cards[index]
                    .children
                    .iter()
                    .filter(|&&child| self.tree.cards[child].score.is_none())
                    .map(|&child| self.tree.cards[child].id.clone())
                    .collect();
                for child in unscored {
                    self.warn(&child, "it has no score, so it counts as 0");
                }
                let margin = self.tree.cards[index]
                    .inputs
                    .iter()
                    .find_map(|(id, from)| (id == "margin").then(|| from.clone()));
                What::BestScore {
                    margin: margin.unwrap_or(Source::Fixed(Value::None)),
                }
            }
            "wait" => What::Wait,
            // `settings` has already complained about a missing one.
            "set_value" | "clear_value" => {
                written.map_or(What::Task, |slot| What::SetValue { slot })
            }
            kinds::GRAPH => match self.graph(
                file,
                &full,
                node.task.as_deref().unwrap_or_default(),
                &node.params,
                GraphKind::Task,
            ) {
                Some((graph, inputs)) => {
                    self.tree.cards[index].inputs = inputs;
                    What::Graph(graph)
                }
                None => What::Task,
            },
            kinds::RUN_BEHAVIOR => self
                .inner(file, node, &full, index, above)
                .unwrap_or(What::Task),
            kinds::PLAN => self.plan(file, node, &full, index),
            kinds::NETWORK => self.steps(file, id, node, index),
            _ => What::Task,
        };
        above.pop();
        self.tree.cards[index].what = what;
        self.tree.cards[index].end = self.tree.cards.len();
        Some(index)
    }

    /// The Task Network card `index`, `id` in its file, with its steps as its
    /// children.
    fn steps(&mut self, file: &File, id: &str, node: &Node, index: usize) -> What {
        let takes_over = !matches!(
            node.settings.get("takes_over"),
            Some(Input::Fixed(Json::String(no))) if no == "no"
        );
        let mut under = node.children.clone();
        while let Some(card) = under.pop() {
            if !self.under_networks.insert(format!("{}{card}", file.prefix)) {
                continue;
            }
            if let Some(node) = file.behavior.nodes.get(&card) {
                under.extend(node.children.iter().cloned());
            }
        }
        let spec = self.network(file, id);
        for step in &spec.steps {
            let child = self.tree.cards.len();
            let written = step.inputs.iter().find_map(|(id, from)| match from {
                Source::Slot(slot) if id == "value" => Some(*slot),
                _ => None,
            });
            let what = match (step.kind.as_str(), &step.graph) {
                (_, Some(graph)) => What::Graph(graph.clone()),
                ("wait", _) => What::Wait,
                ("set_value" | "clear_value", _) => {
                    written.map_or(What::Task, |slot| What::SetValue { slot })
                }
                _ => What::Task,
            };
            let graphs = step.graphs.iter().map(|(graph, params)| {
                let test = Test::Graph {
                    graph: graph.clone(),
                    params: params.clone(),
                };
                (test, OnChange::Nothing)
            });
            self.tree.cards.push(Card {
                id: step.card.clone(),
                name: step.name.clone(),
                kind: step.kind.clone(),
                what,
                parent: Some(index),
                children: Vec::new(),
                end: child + 1,
                inputs: step.inputs.clone(),
                tests: graphs.collect(),
                limits: step.limits.clone(),
                meanwhile: step.meanwhile.clone(),
                score: None,
            });
            self.tree.cards[index].children.push(child);
        }
        What::Network {
            spec: std::sync::Arc::new(spec),
            takes_over,
        }
    }

    fn settings(&mut self, file: &File, node: &Node, full: &str) -> Inputs {
        let mut inputs = Vec::new();
        for field in kinds::kind(&node.kind).map_or(&[][..], |kind| kind.fields) {
            let given = node
                .settings
                .get(field.id)
                .cloned()
                .or_else(|| field.default_value().map(Input::Fixed));
            let missing = matches!(&given, None | Some(Input::Fixed(Json::Null)))
                || matches!(&given, Some(Input::Fixed(Json::String(text))) if text.is_empty());
            if missing {
                self.problem(Some(full), format!("{} is not filled in", field.title));
                continue;
            }
            // The value a card writes is named by its id alone.
            let given = given.map(|given| match given {
                Input::Fixed(Json::String(memory)) if field.holds == Holds::Memory => {
                    Input::Memory(FromMemory { memory })
                }
                other => other,
            });
            let Some(from) =
                given.and_then(|given| self.input(file, full, field.title, &given, None))
            else {
                continue;
            };
            match (field.holds, &from) {
                (Holds::Memory, Source::Slot(_)) => {}
                (Holds::Memory, Source::Fixed(_)) => self.problem(
                    Some(full),
                    format!("{} has to be a memory value", field.title),
                ),
                (Holds::Any(types), Source::Slot(slot))
                    if !types.contains(&self.tree.memory[*slot].value_type) =>
                {
                    let name = self.tree.memory[*slot].name.clone();
                    self.problem(
                        Some(full),
                        format!(
                            "{} cannot be `{name}`: it holds something else",
                            field.title
                        ),
                    );
                }
                _ => {}
            }
            inputs.push((field.id.to_owned(), from));
        }
        inputs
    }

    fn input(
        &mut self,
        file: &File,
        full: &str,
        title: &str,
        input: &Input,
        value_type: Option<ValueType>,
    ) -> Option<Source> {
        match input {
            Input::Fixed(json) => Some(Source::Fixed(
                value_type.map_or_else(|| Value::guess(json), |of| Value::read(of, json)),
            )),
            Input::Memory(from) => {
                let slot = file.slots.get(&from.memory).copied();
                if slot.is_none() {
                    self.problem(
                        Some(full),
                        format!("{title} uses a memory value that is gone"),
                    );
                }
                slot.map(Source::Slot)
            }
        }
    }

    fn condition(
        &mut self,
        file: &File,
        condition: &Condition,
        full: &str,
        parent: Option<usize>,
    ) -> Option<(Test, OnChange)> {
        // Only a Selector has branches below that can be taken over from.
        if condition.on_change.takes_over() {
            let under = parent.map(|parent| self.tree.cards[parent].kind.as_str());
            if under != Some("selector") {
                self.warn(
                    full,
                    "it can only take over from other branches directly under a Selector",
                );
            }
        }
        if let Some(graph) = &condition.graph {
            let (graph, params) =
                self.graph(file, full, graph, &condition.params, GraphKind::Condition)?;
            return Some((Test::Graph { graph, params }, condition.on_change));
        }
        let Some(value) = &condition.value else {
            self.problem(Some(full), "a condition looks at nothing");
            return None;
        };
        let Some(&slot) = file.slots.get(value) else {
            self.problem(
                Some(full),
                "a condition looks at a memory value that is gone",
            );
            return None;
        };
        let value_type = self.tree.memory[slot].value_type;
        let than = match (&condition.than, condition.is) {
            (_, Is::Set | Is::NotSet) => Source::Fixed(Value::None),
            (Some(than), _) => self.input(file, full, "A condition", than, Some(value_type))?,
            (None, _) => {
                self.problem(Some(full), "a condition compares with nothing");
                return None;
            }
        };
        Some((
            Test::Compare {
                slot,
                is: condition.is,
                than,
            },
            condition.on_change,
        ))
    }

    fn graph(
        &mut self,
        file: &File,
        full: &str,
        id: &str,
        params: &BTreeMap<String, Input>,
        kind: GraphKind,
    ) -> Option<(GraphRef, Inputs)> {
        // Of this behavior, or of the one the id names ([`library`]).
        let other;
        let (behavior, id, from) = match library::split(id) {
            None => (file.behavior, id, None),
            Some((named, id)) => {
                let Some(found) = (self.open)(named) else {
                    self.problem(Some(full), format!("`{named}` cannot be read"));
                    return None;
                };
                other = found;
                (&other, id, Some(named.to_owned()))
            }
        };
        let Some(task) = behavior.task(id).filter(|task| task.kind == kind) else {
            let what = if kind == GraphKind::Task {
                "task"
            } else {
                "condition"
            };
            self.problem(Some(full), format!("the {what} it runs is gone"));
            return None;
        };
        let mut inputs = Vec::new();
        for param in &task.params {
            let from = match params.get(&param.id) {
                Some(given) => self.input(file, full, &param.name, given, Some(param.value_type)),
                None => Some(Source::Fixed(
                    param
                        .default
                        .as_ref()
                        .map(|json| Value::read(param.value_type, json))
                        .unwrap_or_default(),
                )),
            };
            let Some(from) = from else { continue };
            if let Source::Slot(slot) = from {
                let held = self.tree.memory[slot].value_type;
                let numbers = [ValueType::Number, ValueType::Integer];
                if held != param.value_type
                    && !(numbers.contains(&held) && numbers.contains(&param.value_type))
                {
                    let name = self.tree.memory[slot].name.clone();
                    self.problem(
                        Some(full),
                        format!("{} cannot be `{name}`: it holds something else", param.name),
                    );
                }
            }
            inputs.push((param.id.clone(), from));
        }
        for gone in params
            .keys()
            .filter(|id| !task.params.iter().any(|param| param.id == **id))
        {
            self.warn(
                full,
                format!("it still has a value for a parameter that is gone (`{gone}`)"),
            );
        }
        let behavior = from.unwrap_or_else(|| self.files.last().cloned().unwrap_or_default());
        Some((
            GraphRef {
                behavior,
                task: id.to_owned(),
            },
            inputs,
        ))
    }

    /// The tree of the behavior a card runs, as that card's child.
    fn inner(
        &mut self,
        file: &File,
        node: &Node,
        full: &str,
        index: usize,
        above: &mut Vec<String>,
    ) -> Option<What> {
        let Some(Input::Fixed(Json::String(name))) = node.settings.get("behavior") else {
            return None;
        };
        if self.files.contains(name) || self.files.len() >= DEPTH {
            self.problem(Some(full), format!("`{name}` ends up running itself"));
            return None;
        }
        let Some(behavior) = (self.open)(name) else {
            self.problem(Some(full), format!("`{name}` cannot be read"));
            return None;
        };
        let prefix = format!("{full}/");
        let start = self.tree.memory.len();
        let slots = self.remember(&behavior, &prefix);
        let memory = start..self.tree.memory.len();
        let mut given = Vec::new();
        for value in &behavior.memory {
            let Some(input) = node.params.get(&value.id) else {
                continue;
            };
            if let Some(from) = self.input(file, full, &value.name, input, Some(value.value_type)) {
                given.push((slots[&value.id], from));
            }
        }
        let Some(root) = &behavior.root else {
            self.problem(Some(full), format!("`{name}` is empty"));
            return None;
        };
        self.files.push(name.clone());
        let child = self.card(
            &File {
                behavior: &behavior,
                slots: &slots,
                prefix: &prefix,
            },
            root,
            Some(index),
            above,
        );
        self.files.pop();
        self.tree.cards[index].children.extend(child);
        Some(What::Inner { memory, given })
    }
}
