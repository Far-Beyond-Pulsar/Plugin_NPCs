//! A Task Network card laid out for the search: its Tasks, one for each set of
//! arguments, with their methods and steps, and the plans already found.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value as Json;

use super::{
    Building, Change, EffectSpec, Fact, File, GraphRef, Inputs, Problem, Slot, Source, Test, Tree,
    Value, fit,
};
use crate::document::{
    Behavior, Condition, Does, EXPECTED_WITHIN, Effect, FromMemory, GraphKind, Input, Is, Keep,
    Limits, Made, MemoryValue, Node, OnChange, Param, ValueType,
};
use crate::htn::{self, COMPARISONS, COUNTERS, METHODS, Part, STEP_CARDS, TASKS};
use crate::kinds;
use crate::mix::Mixed;

/// Plans one network keeps.
pub const CACHED: usize = 256;

/// A Task with its arguments.
#[derive(Clone, Debug)]
pub struct TaskSpec {
    /// The id of its card; `items.behavior#t1` for a shared one.
    pub card: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct MethodSpec {
    pub card: String,
    pub name: String,
    /// The condition graphs that have to allow it.
    pub graphs: Vec<(GraphRef, Inputs)>,
}

#[derive(Clone, Debug)]
pub struct StepSpec {
    pub card: String,
    pub name: String,
    pub kind: String,
    /// The fields or parameters of its task, with arguments filled in.
    pub inputs: Inputs,
    /// The task graph a `graph` step runs.
    pub graph: Option<GraphRef>,
    pub graphs: Vec<(GraphRef, Inputs)>,
    pub limits: Limits,
    /// Task graphs run now and then for as long as it does, and how often.
    pub meanwhile: Vec<(GraphRef, Inputs, f64)>,
    /// What it changes, but for what it adds.
    pub effects: Vec<EffectSpec>,
    /// Whole numbers it adds to when it succeeds, by slot.
    pub adds: Vec<(usize, i64)>,
}

/// What a search came to, as the plans kept hold it.
pub type Found = Arc<Result<htn::Way, htn::NoPlan>>;

/// The plans found, by what they were searched from.
#[derive(Debug, Default)]
struct Cache {
    plans: HashMap<(htn::State, htn::Usable), Found, Mixed>,
    /// The oldest first.
    order: VecDeque<(htn::State, htn::Usable)>,
}

/// A Task Network card. It owns the plans it has found, so a network built
/// anew begins with none.
#[derive(Debug, Default)]
pub struct NetworkSpec {
    pub memory: Vec<Slot>,
    pub facts: Vec<Fact>,
    /// What counters are compared with.
    pub operands: Vec<Source>,
    /// The slot of each counter.
    pub counters: Vec<usize>,
    pub tasks: Vec<TaskSpec>,
    pub methods: Vec<MethodSpec>,
    pub steps: Vec<StepSpec>,
    /// Them all as the search knows them.
    pub search: htn::Network,
    cache: Mutex<Cache>,
}

impl NetworkSpec {
    /// What a search starts from with `memory`, which has a value for each of
    /// [`Self::memory`].
    pub fn state(&self, memory: &[Value]) -> htn::State {
        let facts = self.facts.iter().enumerate();
        let mut sim = htn::Sim {
            facts: facts.fold(0, |all, (n, fact)| {
                all | (u64::from(fact.holds(memory)) << n)
            }),
            ..htn::Sim::default()
        };
        for (counter, &slot) in sim.counters.iter_mut().zip(&self.counters) {
            *counter = memory[slot].number().map(|n| n as i64);
        }
        let operands = self
            .operands
            .iter()
            .map(|from| {
                let value = match from {
                    Source::Slot(slot) => &memory[*slot],
                    Source::Fixed(value) => value,
                };
                // One zero, so that both make one key.
                value.number().map(|n| (n + 0.0).to_bits())
            })
            .collect();
        htn::State { sim, operands }
    }

    /// The plan from `memory`, and whether it had to be searched for.
    pub fn plan(&self, memory: &[Value], usable: htn::Usable) -> (Found, bool) {
        let state = self.state(memory);
        match self.kept(&state, usable) {
            Some(found) => (found, false),
            None => (self.search_from(state, usable), true),
        }
    }

    /// The plan already found from `state`.
    pub fn kept(&self, state: &htn::State, usable: htn::Usable) -> Option<Found> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.plans.get(&(state.clone(), usable)).cloned()
    }

    /// Search from `state` and keep what is found.
    pub fn search_from(&self, state: htn::State, usable: htn::Usable) -> Found {
        let found = Arc::new(htn::decompose(&self.search, &state, usable, None));
        let key = (state, usable);
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = cache.plans.get(&key) {
            return found.clone();
        }
        if cache.order.len() == CACHED
            && let Some(oldest) = cache.order.pop_front()
        {
            cache.plans.remove(&oldest);
        }
        cache.order.push_back(key.clone());
        cache.plans.insert(key, found.clone());
        found
    }

    /// The slots a search and the rest of a plan read.
    pub fn reads(&self) -> BTreeSet<usize> {
        let slot = |from: &Source| match from {
            Source::Slot(slot) => Some(*slot),
            Source::Fixed(_) => None,
        };
        let facts = self.facts.iter();
        facts
            .clone()
            .map(|fact| fact.slot)
            .chain(facts.filter_map(|fact| slot(&fact.than)))
            .chain(self.operands.iter().filter_map(slot))
            .chain(self.counters.iter().copied())
            .collect()
    }

    /// The plan from `memory` with every method looked at on the way. Nothing
    /// is kept.
    pub fn trace(
        &self,
        memory: &[Value],
        usable: htn::Usable,
    ) -> (Result<htn::Way, htn::NoPlan>, Vec<htn::Tried>) {
        self.trace_from(&self.state(memory), usable)
    }

    /// The same from a state that was kept.
    pub fn trace_from(
        &self,
        state: &htn::State,
        usable: htn::Usable,
    ) -> (Result<htn::Way, htn::NoPlan>, Vec<htn::Tried>) {
        let mut trace = Vec::new();
        let way = htn::decompose(&self.search, state, usable, Some(&mut trace));
        (way, trace)
    }
}

/// Check the Task Network card `card` of `behavior`, the file `name`, and lay
/// it out. `open` gives the files its shared Tasks are in. A network comes out
/// unless something in the way does.
pub fn network(
    name: &str,
    behavior: &Behavior,
    card: &str,
    open: &dyn Fn(&str) -> Option<Behavior>,
) -> (Option<NetworkSpec>, Vec<Problem>) {
    let mut building = Building {
        tree: Tree::default(),
        problems: Vec::new(),
        open,
        files: vec![name.to_owned()],
        under_networks: HashSet::new(),
    };
    let slots = building.remember(behavior, "");
    let file = File {
        behavior,
        slots: &slots,
        prefix: "",
    };
    let mut spec = building.network(&file, card);
    spec.memory = std::mem::take(&mut building.tree.memory);
    let stands = building.problems.iter().all(|problem| problem.harmless);
    (stands.then_some(spec), building.problems)
}

impl Building<'_> {
    /// Lay out the Task Network card `card` of `file` for the search, against
    /// the memory laid out so far. Its `memory` is left empty.
    pub(super) fn network(&mut self, file: &File, card: &str) -> NetworkSpec {
        let name = self.files.last().cloned().unwrap_or_default();
        // Graphs of a shared Task are found in its file, which sets this.
        let files = self.files.clone();
        let from = self.problems.len();
        let mut laying = Laying {
            building: &mut *self,
            slots: file.slots.clone(),
            prefix: file.prefix.to_owned(),
            files: vec![(name, file.behavior.clone())],
            instances: Vec::new(),
            methods: Vec::new(),
            steps: Vec::new(),
            lists: Vec::new(),
            uses: Vec::new(),
        };
        laying.lay_out(card);
        let spec = laying.number();
        self.files = files;
        let mut seen = HashSet::new();
        for problem in self.problems.split_off(from) {
            if seen.insert((problem.node.clone(), problem.message.clone())) {
                self.problems.push(problem);
            }
        }
        spec
    }
}

/// What a parameter stands for: a memory value of the network's behavior, or a
/// value.
type Args = Vec<(String, Input)>;

struct Instance {
    file: usize,
    task: String,
    args: Args,
    /// The card that made it: where its limits and arguments are reported.
    via: String,
}

/// Where a card is being read.
struct Scope {
    file: usize,
    /// Before its id, for one of a shared Task.
    prefix: String,
    params: Vec<Param>,
    args: Args,
    via: String,
}

/// Whether a card of `behavior` writes `value`, or a graph names it: a graph
/// writes memory through the NPC's functions, by name.
fn is_written(behavior: &Behavior, value: &MemoryValue) -> bool {
    fn names(json: &Json, name: &str) -> bool {
        match json {
            Json::String(text) => text == name,
            Json::Array(all) => all.iter().any(|json| names(json, name)),
            Json::Object(all) => all.values().any(|json| names(json, name)),
            _ => false,
        }
    }
    let by_card = behavior.nodes.values().any(|node| {
        let fields = kinds::kind(&node.kind).map_or(&[][..], |kind| kind.fields);
        let mut fields = fields.iter().filter(|it| it.holds == kinds::Holds::Memory);
        let effects = node.action.iter().flat_map(|action| &action.effects);
        fields.any(|field| {
            matches!(node.settings.get(field.id), Some(Input::Fixed(Json::String(id))) if *id == value.id)
        }) || effects.into_iter().any(|effect| effect.value == value.id)
    });
    let mut graphs = behavior.tasks.iter();
    by_card || graphs.any(|task| names(&task.graph, &value.name))
}

/// A method or a step before its comparisons have numbers.
struct Raw {
    card: String,
    name: String,
    never: bool,
    compare: Vec<(usize, Is, Source)>,
    graphs: Vec<(GraphRef, Inputs)>,
}

struct RawStep {
    raw: Raw,
    kind: String,
    inputs: Inputs,
    graph: Option<GraphRef>,
    limits: Limits,
    meanwhile: Vec<(GraphRef, Inputs, f64)>,
    effects: Vec<EffectSpec>,
    adds: Vec<(usize, i64)>,
}

struct Laying<'b, 'a> {
    building: &'b mut Building<'a>,
    /// The memory of the network's behavior, by id.
    slots: HashMap<String, usize>,
    /// Before the ids of its cards, for a behavior that another runs.
    prefix: String,
    /// The behavior, then each a shared Task is in.
    files: Vec<(String, Behavior)>,
    instances: Vec<Instance>,
    methods: Vec<(Raw, Vec<Part>)>,
    steps: Vec<RawStep>,
    /// Of each instance: its card, name and methods.
    lists: Vec<(TaskSpec, Vec<u8>)>,
    /// The Do cards: the method each is in, which of its parts it is, and its
    /// id.
    uses: Vec<(usize, usize, String)>,
}

impl Laying<'_, '_> {
    fn problem(&mut self, node: &str, message: impl Into<String>) {
        self.building.problem(Some(node), message);
    }

    fn lay_out(&mut self, card: &str) {
        let full = format!("{}{card}", self.prefix);
        let Some(node) = self.files[0].1.nodes.get(card).cloned() else {
            return self.problem(&full, "the card is gone");
        };
        let card = full.as_str();
        if node.kind != kinds::NETWORK {
            return self.problem(card, "this card is no Task Network");
        }
        let Some(first) = node.children.first() else {
            return self.problem(card, "it has no Task, so it always fails");
        };
        self.instance(0, first, card, |laying, params| {
            laying.arguments(None, &BTreeMap::new(), params, card)
        });
        let mut at = 0;
        while at < self.instances.len() {
            self.task(at);
            at += 1;
        }
        for id in &node.children {
            let used = self
                .instances
                .iter()
                .any(|it| it.file == 0 && it.task == *id);
            if !used {
                let id = format!("{}{id}", self.prefix);
                self.building.warn(&id, "nothing uses this Task");
            }
        }
    }

    /// The number of the Task `task` of file `file` with the arguments `args`
    /// gives for its parameters.
    fn instance(
        &mut self,
        file: usize,
        task: &str,
        via: &str,
        args: impl FnOnce(&mut Self, &[Param]) -> Option<Args>,
    ) -> Option<u8> {
        let node = self.files[file].1.nodes.get(task);
        let Some(node) = node.filter(|node| node.kind == kinds::COMPOUND) else {
            self.problem(via, format!("the Task `{task}` it stands for is gone"));
            return None;
        };
        let params = node.task_params.clone();
        let args = args(self, &params)?;
        let known = self
            .instances
            .iter()
            .position(|it| it.file == file && it.task == task && it.args == args);
        if let Some(known) = known {
            return Some(known as u8);
        }
        if self.instances.len() == TASKS {
            self.problem(
                via,
                format!("a network has at most {TASKS} Tasks, counting each set of arguments"),
            );
            return None;
        }
        self.instances.push(Instance {
            file,
            task: task.to_owned(),
            args,
            via: via.to_owned(),
        });
        Some((self.instances.len() - 1) as u8)
    }

    /// What `given` on a card of `scope` makes of `params`.
    fn arguments(
        &mut self,
        scope: Option<&Scope>,
        given: &BTreeMap<String, Input>,
        params: &[Param],
        card: &str,
    ) -> Option<Args> {
        let mut args = Vec::new();
        let mut whole = true;
        for param in params {
            let input = match given.get(&param.id) {
                Some(input) => match scope {
                    Some(scope) => self.resolve(scope, input, card),
                    None => Some(input.clone()),
                },
                None => param.default.clone().map(Input::Fixed),
            };
            let Some(input) = input else {
                self.problem(
                    card,
                    format!("the parameter `{}` is left empty", param.name),
                );
                whole = false;
                continue;
            };
            let fits = match &input {
                Input::Fixed(json) => Value::read(param.value_type, json).is_set(),
                Input::Memory(from) => {
                    let held = self
                        .slots
                        .get(&from.memory)
                        .map(|&slot| self.building.tree.memory[slot].value_type);
                    let numbers = [ValueType::Number, ValueType::Integer];
                    held.is_some_and(|held| {
                        held == param.value_type
                            || numbers.contains(&held) && numbers.contains(&param.value_type)
                    })
                }
            };
            if !fits {
                self.problem(
                    card,
                    format!("the parameter `{}` cannot be that", param.name),
                );
                whole = false;
            }
            args.push((param.id.clone(), input));
        }
        for gone in given
            .keys()
            .filter(|id| !params.iter().any(|param| param.id == **id))
        {
            self.building.warn(
                card,
                format!("it still has a value for a parameter that is gone (`{gone}`)"),
            );
        }
        whole.then_some(args)
    }

    /// `input` with a parameter replaced by its argument. A shared Task has
    /// nothing but its parameters.
    fn resolve(&mut self, scope: &Scope, input: &Input, card: &str) -> Option<Input> {
        let Input::Memory(from) = input else {
            return Some(input.clone());
        };
        if let Some((_, arg)) = scope.args.iter().find(|(id, _)| *id == from.memory) {
            return Some(arg.clone());
        }
        // One without an argument has been complained about.
        let is_param = scope.params.iter().any(|param| param.id == from.memory);
        if scope.file != 0 && !is_param {
            self.problem(card, "a shared Task reads and writes only its parameters");
            return None;
        }
        Some(input.clone())
    }

    /// Cards that only hold others take nothing that a running card does.
    fn plain(&mut self, node: &Node, card: &str, conditions: bool) {
        if !node.limits.is_none() || !node.meanwhile.is_empty() {
            self.problem(card, "it takes no limits and no Meanwhile graphs");
        }
        if !conditions && !node.conditions.is_empty() {
            self.problem(card, "its conditions belong on a method");
        }
    }

    fn task(&mut self, at: usize) {
        let it = &self.instances[at];
        let (file, task, args, via) = (it.file, it.task.clone(), it.args.clone(), it.via.clone());
        let node = self.files[file].1.nodes[&task].clone();
        let prefix = if file == 0 {
            self.prefix.clone()
        } else {
            format!("{}{}#", self.prefix, self.files[file].0)
        };
        let scope = Scope {
            file,
            prefix,
            params: node.task_params.clone(),
            args,
            via,
        };
        let card = format!("{}{task}", scope.prefix);
        self.plain(&node, &card, false);
        for param in &scope.params {
            if self.files[file].1.memory.iter().any(|it| it.id == param.id) {
                self.problem(
                    &card,
                    format!("`{}` has the id of a memory value", param.name),
                );
            }
        }
        if node.children.is_empty() {
            self.building
                .warn(&card, "it has no method, so it always fails");
        }
        let mut methods = Vec::new();
        for id in &node.children {
            if let Some(method) = self.method(&scope, id, &card) {
                methods.push(method);
            }
        }
        let name = if node.name.is_empty() {
            "Task".to_owned()
        } else {
            node.name.clone()
        };
        self.lists.push((TaskSpec { card, name }, methods));
    }

    fn method(&mut self, scope: &Scope, id: &str, task: &str) -> Option<u8> {
        let full = format!("{}{id}", scope.prefix);
        let node = self.files[scope.file].1.nodes.get(id).cloned();
        let Some(node) = node.filter(|node| node.kind == kinds::METHOD) else {
            self.problem(task, format!("`{full}` under it is no method"));
            return None;
        };
        if self.methods.len() == METHODS {
            self.problem(
                &scope.via,
                format!("a network has at most {METHODS} methods, counting each copy"),
            );
            return None;
        }
        self.plain(&node, &full, true);
        let name = if node.name.is_empty() {
            "Method".to_owned()
        } else {
            node.name.clone()
        };
        let raw = self.conditions(scope, &node, &full, name);
        // Its place is taken before its parts add theirs.
        let at = self.methods.len();
        self.methods.push((raw, Vec::new()));
        let mut parts = Vec::new();
        for id in &node.children {
            if let Some(part) = self.part(scope, id, &full) {
                if matches!(part, Part::Task(_)) {
                    let card = format!("{}{id}", scope.prefix);
                    self.uses.push((at, parts.len(), card));
                }
                parts.push(part);
            }
        }
        self.methods[at].1 = parts;
        Some(at as u8)
    }

    fn part(&mut self, scope: &Scope, id: &str, method: &str) -> Option<Part> {
        let full = format!("{}{id}", scope.prefix);
        let Some(node) = self.files[scope.file].1.nodes.get(id).cloned() else {
            self.problem(method, format!("the card `{full}` it leads to is gone"));
            return None;
        };
        if node.kind != kinds::USE {
            return self.step(scope, &node, &full).map(Part::Step);
        }
        self.plain(&node, &full, false);
        let of = node.of.clone().unwrap_or_default();
        let (file, task) = match of.split_once('#') {
            Some((name, task)) => (self.file(name, &full)?, task.to_owned()),
            None => (scope.file, of.clone()),
        };
        self.instance(file, &task, &full, |laying, params| {
            laying.arguments(Some(scope), &node.params, params, &full)
        })
        .map(Part::Task)
    }

    fn file(&mut self, name: &str, card: &str) -> Option<usize> {
        if let Some(known) = self.files.iter().position(|(known, _)| known == name) {
            return Some(known);
        }
        let Some(behavior) = (self.building.open)(name) else {
            self.problem(card, format!("`{name}` cannot be read"));
            return None;
        };
        self.files.push((name.to_owned(), behavior));
        Some(self.files.len() - 1)
    }

    /// The conditions of a method or a step, with arguments filled in.
    fn conditions(&mut self, scope: &Scope, node: &Node, full: &str, name: String) -> Raw {
        let mut raw = Raw {
            card: full.to_owned(),
            name,
            never: false,
            compare: Vec::new(),
            graphs: Vec::new(),
        };
        for condition in &node.conditions {
            if condition.on_change != OnChange::Nothing {
                self.problem(
                    full,
                    "the planner watches what it needs, so leave \"when it changes\" at nothing",
                );
            }
            let Some(condition) = self.filled(scope, condition, full, &mut raw.never) else {
                continue;
            };
            let behavior = &self.files[scope.file].1;
            let file = File {
                behavior,
                slots: &self.slots,
                prefix: &scope.prefix,
            };
            // Graphs are found in the file the card is in.
            self.building.files = vec![self.files[scope.file].0.clone()];
            match self.building.condition(&file, &condition, full, None) {
                Some((Test::Compare { slot, is, than }, _)) => {
                    raw.compare.push((slot, is, than));
                }
                Some((Test::Graph { graph, params }, _)) => raw.graphs.push((graph, params)),
                None => {}
            }
        }
        raw
    }

    /// A condition with arguments for parameters; nothing when it needs no
    /// looking at. `never` is set when it cannot hold.
    fn filled(
        &mut self,
        scope: &Scope,
        condition: &Condition,
        full: &str,
        never: &mut bool,
    ) -> Option<Condition> {
        let mut condition = condition.clone();
        // When it changes has been complained about.
        condition.on_change = OnChange::Nothing;
        for input in condition.params.values_mut() {
            *input = self.resolve(scope, input, full)?;
        }
        if condition.graph.is_some() {
            return Some(condition);
        }
        if let Some(than) = &condition.than {
            condition.than = Some(self.resolve(scope, than, full)?);
        }
        let Some(value) = condition.value.clone() else {
            return Some(condition);
        };
        let from = Input::Memory(FromMemory { memory: value });
        match self.resolve(scope, &from, full)? {
            Input::Memory(from) => condition.value = Some(from.memory),
            Input::Fixed(json) => {
                let value_type = scope
                    .params
                    .iter()
                    .find(|param| Some(&param.id) == condition.value.as_ref())
                    .map_or_else(ValueType::default, |param| param.value_type);
                let than = match &condition.than {
                    Some(Input::Fixed(than)) => Value::read(value_type, than),
                    None => Value::None,
                    Some(Input::Memory(_)) => {
                        self.problem(
                            &scope.via,
                            "a fixed argument is compared with a memory value",
                        );
                        return None;
                    }
                };
                *never |= !Test::compare(condition.is, &Value::read(value_type, &json), &than);
                return None;
            }
        }
        Some(condition)
    }

    fn step(&mut self, scope: &Scope, node: &Node, full: &str) -> Option<u8> {
        let is_task = node.kind == kinds::GRAPH
            || kinds::kind(&node.kind).is_some_and(|kind| kind.group == kinds::Group::Task)
                && node.kind != kinds::RUN_BEHAVIOR;
        if !is_task {
            self.problem(full, "a step of a method is a task or a Do");
            return None;
        }
        if self.steps.len() == STEP_CARDS {
            self.problem(
                &scope.via,
                format!("a network has at most {STEP_CARDS} step cards, counting each copy"),
            );
            return None;
        }
        let limits = &node.limits;
        if limits.repeat.is_some() || limits.invert || limits.ignore_failure {
            self.problem(
                full,
                "the planner decides what a step's end means, so it takes no repeat, \
                 invert or ignore failure",
            );
        }
        let mut filled = node.clone();
        let fields = kinds::kind(&node.kind).map_or(&[][..], |kind| kind.fields);
        for field in fields {
            let Some(mut input) = filled.settings.get(field.id).cloned() else {
                continue;
            };
            // The value a card writes is named by its id alone.
            if field.holds == kinds::Holds::Memory
                && let Input::Fixed(Json::String(memory)) = &input
            {
                input = Input::Memory(FromMemory {
                    memory: memory.clone(),
                });
            }
            let input = self.resolve(scope, &input, full)?;
            filled.settings.insert(field.id.to_owned(), input);
        }
        for input in filled.params.values_mut() {
            *input = self.resolve(scope, input, full)?;
        }
        let task = node
            .task
            .as_deref()
            .and_then(|task| self.files[scope.file].1.task(task));
        let name = [
            node.name.as_str(),
            task.map_or("", |task| &task.name),
            kinds::kind(&node.kind).map_or("Task", |kind| kind.title),
        ]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default()
        .to_owned();
        let raw = self.conditions(scope, node, full, name);
        let mut beside = node.meanwhile.clone();
        for side in &mut beside {
            for input in side.params.values_mut() {
                *input = self.resolve(scope, input, full)?;
            }
        }

        let behavior = &self.files[scope.file].1;
        let file = File {
            behavior,
            slots: &self.slots,
            prefix: &scope.prefix,
        };
        self.building.files = vec![self.files[scope.file].0.clone()];
        let mut inputs = self.building.settings(&file, &filled, full);
        let mut graph = None;
        if node.kind == kinds::GRAPH {
            let task = node.task.as_deref().unwrap_or_default();
            if let Some((found, given)) =
                self.building
                    .graph(&file, full, task, &filled.params, GraphKind::Task)
            {
                (graph, inputs) = (Some(found), given);
            }
        }

        let mut meanwhile = Vec::new();
        for side in &beside {
            if let Some((found, given)) =
                self.building
                    .graph(&file, full, &side.task, &side.params, GraphKind::Task)
            {
                meanwhile.push((found, given, side.every.max(0.05)));
            }
        }

        let mut step = RawStep {
            raw,
            kind: node.kind.clone(),
            inputs,
            graph,
            limits: node.limits.clone(),
            meanwhile,
            effects: Vec::new(),
            adds: Vec::new(),
        };
        for effect in node.action.iter().flat_map(|action| &action.effects) {
            self.effect(scope, full, effect, &mut step);
        }
        self.steps.push(step);
        Some((self.steps.len() - 1) as u8)
    }

    fn effect(&mut self, scope: &Scope, full: &str, effect: &Effect, step: &mut RawStep) {
        // What is wrong with an argument is on the card that gave it.
        let is_param = scope.params.iter().any(|param| param.id == effect.value);
        let on: &str = if is_param { &scope.via } else { full };
        let from = Input::Memory(FromMemory {
            memory: effect.value.clone(),
        });
        let Some(input) = self.resolve(scope, &from, full) else {
            return;
        };
        let Input::Memory(from) = input else {
            return self.problem(
                on,
                "a step changes this parameter, so it needs a memory value",
            );
        };
        let Some(&slot) = self.slots.get(&from.memory) else {
            return self.problem(on, "it changes a memory value that is gone");
        };
        let (name, value_type, sensed) = {
            let value = &self.building.tree.memory[slot];
            (value.name.clone(), value.value_type, value.sense.is_some())
        };
        if effect.made == Made::Written && sensed {
            self.problem(
                on,
                format!(
                    "a sense keeps `{name}`, so the planner cannot write it: expect or hope it"
                ),
            );
        }
        if effect.made == Made::Written && effect.does == Does::Fill {
            self.problem(
                on,
                format!("nobody knows what to write into `{name}`: expect or hope it"),
            );
        }
        let change = match effect.does {
            Does::Add => {
                let by = effect.to.as_ref().and_then(Json::as_i64);
                match by {
                    Some(by) if value_type == ValueType::Integer => {
                        if effect.made != Made::Written {
                            self.problem(
                                on,
                                format!("only the planner knows how much it adds to `{name}`"),
                            );
                        }
                        step.adds.push((slot, by));
                    }
                    _ => self.problem(on, "only a whole number is added, to a whole number"),
                }
                return;
            }
            Does::Clear => Change::To(Value::None),
            Does::Fill => Change::Fill,
            Does::Set => {
                let to = effect
                    .to
                    .as_ref()
                    .map(|json| Value::read(value_type, json))
                    .unwrap_or_default();
                if !to.is_set() {
                    return self.problem(on, format!("it sets `{name}` to nothing it can hold"));
                }
                Change::To(fit(to, &self.building.tree, slot))
            }
        };
        step.effects.push(EffectSpec {
            slot,
            change,
            made: effect.made,
            within: effect.within.unwrap_or(EXPECTED_WITHIN).max(0.0),
            until_plan_ends: effect.made == Made::Written && effect.keep == Keep::Plan,
        });
    }

    /// Give every comparison its number, now that it is known which values are
    /// counted.
    fn number(&mut self) -> NetworkSpec {
        let mut spec = NetworkSpec::default();
        let counted: BTreeSet<usize> = self
            .steps
            .iter()
            .flat_map(|step| step.adds.iter().map(|&(slot, _)| slot))
            .collect();
        spec.counters = counted.into_iter().collect();
        if spec.counters.len() > COUNTERS {
            let card = self.steps.first().map_or("", |step| &step.raw.card);
            let card = card.to_owned();
            self.problem(&card, format!("a network counts at most {COUNTERS} values"));
            spec.counters.truncate(COUNTERS);
        }
        let written: HashSet<usize> = self
            .steps
            .iter()
            .flat_map(|step| {
                let effects = step.effects.iter().map(|effect| effect.slot);
                effects.chain(step.adds.iter().map(|&(slot, _)| slot))
            })
            .collect();

        self.never_written(&written);

        let methods = std::mem::take(&mut self.methods);
        for (raw, parts) in methods {
            let needs = self.needs(&mut spec, &raw, &written);
            spec.search.methods.push(htn::Method { needs, parts });
            spec.methods.push(MethodSpec {
                card: raw.card,
                name: raw.name,
                graphs: raw.graphs,
            });
        }
        let steps = std::mem::take(&mut self.steps);
        // Every comparison has a number before any effect is weighed.
        let needs: Vec<htn::Needs> = steps
            .iter()
            .map(|step| self.needs(&mut spec, &step.raw, &written))
            .collect();
        for (step, needs) in steps.into_iter().zip(needs) {
            let mut search = htn::Step {
                needs,
                ..htn::Step::default()
            };
            for effect in &step.effects {
                if let Some(counter) = spec.counters.iter().position(|&slot| slot == effect.slot) {
                    let to = match &effect.change {
                        Change::To(value) => value.number().map(|n| n as i64),
                        Change::Fill => {
                            self.problem(
                                &step.raw.card,
                                "nobody can count on from a value nobody knows",
                            );
                            None
                        }
                    };
                    search.counts.push((counter as u8, htn::Op::Set(to)));
                    continue;
                }
                for (n, fact) in spec.facts.iter().enumerate() {
                    if fact.slot != effect.slot {
                        continue;
                    }
                    let holds = match &effect.change {
                        Change::To(value) => match &fact.than {
                            Source::Fixed(than) => Test::compare(fact.is, value, than),
                            Source::Slot(_) => false,
                        },
                        Change::Fill => fact.is == Is::Set,
                    };
                    if holds {
                        search.adds |= 1 << n;
                    } else {
                        search.removes |= 1 << n;
                    }
                }
            }
            search.removes &= !search.adds;
            for &(slot, by) in &step.adds {
                if let Some(counter) = spec.counters.iter().position(|&known| known == slot) {
                    search.counts.push((counter as u8, htn::Op::Add(by)));
                }
            }
            spec.search.steps.push(search);
            spec.steps.push(StepSpec {
                card: step.raw.card,
                name: step.raw.name,
                kind: step.kind,
                inputs: step.inputs,
                graph: step.graph,
                graphs: step.raw.graphs,
                limits: step.limits,
                meanwhile: step.meanwhile,
                effects: step.effects,
                adds: step.adds,
            });
        }
        for (task, methods) in std::mem::take(&mut self.lists) {
            spec.tasks.push(task);
            spec.search.tasks.push(methods);
        }
        self.round_and_round(&spec.search);
        spec
    }

    /// Say which values are compared that nothing is seen to change.
    fn never_written(&mut self, written: &HashSet<usize>) {
        let behavior = &self.files[0].1;
        let ids = behavior.memory.iter().filter(|value| {
            !value.per_npc
                && !value.from_outside
                && value.filled_by.is_none()
                && !is_written(behavior, value)
        });
        let still: HashMap<usize, String> = ids
            .filter_map(|value| Some((*self.slots.get(&value.id)?, value.name.clone())))
            .filter(|(slot, _)| !written.contains(slot))
            .collect();
        let steps = self.steps.iter().map(|step| &step.raw);
        let all = self.methods.iter().map(|(raw, _)| raw).chain(steps);
        let mut said = HashSet::new();
        let mut found = Vec::new();
        for raw in all {
            for (slot, ..) in &raw.compare {
                if let Some(name) = still.get(slot).filter(|_| said.insert(*slot)) {
                    found.push((raw.card.clone(), name.clone()));
                }
            }
        }
        for (card, name) in found {
            self.building.warn(
                &card,
                format!(
                    "nothing here changes `{name}`: if the level or a script does, mark it as set from outside"
                ),
            );
        }
    }

    /// Say which Do cards lead back to the Task they are in before anything has
    /// changed: the search turns back there, always.
    fn round_and_round(&mut self, search: &htn::Network) {
        let changes = |step: u8| {
            let step = &search.steps[usize::from(step)];
            step.adds != 0 || step.removes != 0 || !step.counts.is_empty()
        };
        // From each Task, those that a method meets with nothing changed yet.
        let at_once = |method: usize| {
            let parts = search.methods[method].parts.iter().enumerate();
            parts
                .take_while(move |(_, part)| !matches!(part, Part::Step(step) if changes(*step)))
                .filter_map(|(n, part)| match part {
                    Part::Task(task) => Some((n, usize::from(*task))),
                    Part::Step(_) => None,
                })
        };
        let leads = |task: usize| {
            let methods = search.tasks.get(task).into_iter().flatten();
            methods.flat_map(|&method| at_once(usize::from(method)).take(1))
        };
        let owner = |method: usize| {
            let mut tasks = search.tasks.iter();
            tasks.position(|methods| methods.iter().any(|&m| usize::from(m) == method))
        };
        let mut found = Vec::new();
        for (method, part, card) in &self.uses {
            let Some(home) = owner(*method) else { continue };
            // What a Task before it changes is not looked into.
            let Some((n, first)) = at_once(*method).next() else {
                continue;
            };
            if n != *part {
                continue;
            }
            let (mut seen, mut open) = (HashSet::new(), vec![first]);
            while let Some(task) = open.pop() {
                if seen.insert(task) {
                    open.extend(leads(task).map(|(_, task)| task));
                }
            }
            if seen.contains(&home) {
                found.push(card.clone());
            }
        }
        for card in found {
            self.building.warn(
                &card,
                "it leads back to the Task it is in with nothing changed, so this way is never taken",
            );
        }
    }

    fn needs(&mut self, spec: &mut NetworkSpec, raw: &Raw, written: &HashSet<usize>) -> htn::Needs {
        let mut needs = htn::Needs {
            never: raw.never,
            ..htn::Needs::default()
        };
        for (slot, is, than) in &raw.compare {
            let (slot, is) = (*slot, *is);
            let counter = spec.counters.iter().position(|&known| known == slot);
            if let Source::Slot(other) = than
                && (written.contains(other) || counter.is_none() && written.contains(&slot))
            {
                self.problem(
                    &raw.card,
                    "it compares two memory values of which a step changes one, \
                     which no plan can foresee",
                );
            }
            let comparisons = spec.facts.len() + spec.operands.len();
            let Some(counter) = counter else {
                let fact = Fact {
                    slot,
                    is,
                    than: than.clone(),
                };
                let n = match spec.facts.iter().position(|known| *known == fact) {
                    Some(n) => n,
                    None if comparisons < COMPARISONS => {
                        spec.facts.push(fact);
                        spec.facts.len() - 1
                    }
                    None => {
                        self.too_many_comparisons(&raw.card);
                        continue;
                    }
                };
                needs.facts |= 1 << n;
                continue;
            };
            let n = match spec.operands.iter().position(|known| known == than) {
                Some(n) => n,
                None if comparisons < COMPARISONS => {
                    spec.operands.push(than.clone());
                    spec.operands.len() - 1
                }
                None => {
                    self.too_many_comparisons(&raw.card);
                    continue;
                }
            };
            needs.checks.push(htn::Check {
                counter: counter as u8,
                is,
                than: n as u8,
            });
        }
        needs
    }

    fn too_many_comparisons(&mut self, card: &str) {
        self.problem(
            card,
            format!("a network looks at no more than {COMPARISONS} different comparisons"),
        );
    }
}
