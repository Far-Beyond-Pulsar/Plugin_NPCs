//! A Plan card laid out for the search: its facts, goals and actions.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use super::{Building, File, Source, Test, Value, What, fit};
use crate::document::{
    ActionData, Condition, Does, EXPECTED_WITHIN, Effect, Input, Is, Keep, Made, Node, OnChange,
    ValueType,
};
use crate::kinds;
use crate::plan::{self, ACTIONS, Action, FACTS, GOALS};

/// A comparison that a goal wants or an action needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub slot: usize,
    pub is: Is,
    pub than: Source,
}

impl Fact {
    pub fn holds(&self, memory: &[Value]) -> bool {
        let than = match &self.than {
            Source::Slot(slot) => &memory[*slot],
            Source::Fixed(value) => value,
        };
        Test::compare(self.is, &memory[self.slot], than)
    }
}

#[derive(Clone, Debug)]
pub struct GoalSpec {
    pub id: String,
    pub name: String,
    pub priority: Source,
    /// All of which hold where the goal applies.
    pub when: Vec<Fact>,
    /// The facts that are to hold, as bits.
    pub wants: u64,
}

/// What one goal comes to when tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tried {
    pub goal: usize,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    DoesNotApply,
    Holds,
    /// The cards to run, and what they cost together.
    Plan {
        cards: Vec<usize>,
        cost: u32,
    },
    NoPlan(plan::NoPlan),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// To this; [`Value::None`] clears.
    To(Value),
    /// It will hold something.
    Fill,
}

#[derive(Clone, Debug)]
pub struct EffectSpec {
    pub slot: usize,
    pub change: Change,
    pub made: Made,
    /// Seconds an expected one has to come true.
    pub within: f64,
    /// Back to its default when the plan ends.
    pub until_plan_ends: bool,
}

#[derive(Clone, Debug)]
pub struct ActionSpec {
    pub card: usize,
    pub cost: u32,
    /// The slot its cost grows with the way to, and by how much a metre.
    pub near: Option<(usize, f64)>,
    pub effects: Vec<EffectSpec>,
}

impl ActionSpec {
    /// What it costs with `metres` to where `near` says.
    pub fn cost_at(&self, metres: Option<f64>) -> u32 {
        let way = self.near.zip(metres);
        let extra = way.map_or(0.0, |((_, per_metre), metres)| (metres * per_metre).ceil());
        self.cost.saturating_add(extra.clamp(0.0, 1.0e6) as u32)
    }
}

/// What one action of a Plan card can lead to, each with the facts it is
/// about, as bits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leads {
    /// The other actions that need something this one makes hold.
    pub actions: Vec<(usize, u64)>,
    /// The goals that want something it makes hold.
    pub goals: Vec<(usize, u64)>,
    /// What it needs that no other action makes hold.
    pub from_world: u64,
}

/// A Plan card. Its actions are its children, in the same order.
#[derive(Clone, Debug, Default)]
pub struct PlanSpec {
    pub facts: Vec<Fact>,
    pub goals: Vec<GoalSpec>,
    pub actions: Vec<ActionSpec>,
    /// The actions as the search knows them.
    pub search: Vec<Action>,
    pub takes_over: bool,
}

impl PlanSpec {
    /// The facts that hold.
    pub fn state(&self, memory: &[Value]) -> u64 {
        let facts = self.facts.iter().enumerate();
        facts.fold(0, |state, (n, fact)| {
            state | (u64::from(fact.holds(memory)) << n)
        })
    }

    pub fn applies(&self, goal: usize, memory: &[Value]) -> bool {
        self.goals[goal].when.iter().all(|fact| fact.holds(memory))
    }

    pub fn priority(&self, goal: usize, memory: &[Value]) -> f64 {
        match &self.goals[goal].priority {
            Source::Slot(slot) => memory[*slot].number(),
            Source::Fixed(value) => value.number(),
        }
        .unwrap_or_default()
    }

    /// The goals by priority, the highest first.
    pub fn by_priority(&self, memory: &[Value]) -> Vec<usize> {
        let mut goals: Vec<usize> = (0..self.goals.len()).collect();
        // Stable: equal ones keep their order.
        goals.sort_by(|&a, &b| {
            self.priority(b, memory)
                .total_cmp(&self.priority(a, memory))
        });
        goals
    }

    /// Which action can lead to which, one entry an action. It is read from
    /// what they need and change, whatever memory holds now; condition graphs
    /// are not seen.
    pub fn leads(&self) -> Vec<Leads> {
        let shared = |to: u64, made: u64| (to & made != 0).then_some(to & made);
        self.search
            .iter()
            .enumerate()
            .map(|(n, action)| {
                let others = self.search.iter().enumerate().filter(|&(m, _)| m != n);
                let made = others.clone().fold(0, |all, (_, other)| all | other.adds);
                Leads {
                    actions: others
                        .filter_map(|(m, other)| Some((m, shared(other.needs, action.adds)?)))
                        .collect(),
                    goals: self
                        .goals
                        .iter()
                        .enumerate()
                        .filter_map(|(g, goal)| Some((g, shared(goal.wants, action.adds)?)))
                        .collect(),
                    from_world: action.needs & !made,
                }
            })
            .collect()
    }

    /// Every memory value it reads.
    pub fn reads(&self) -> BTreeSet<usize> {
        let goals = self.goals.iter();
        let facts = self
            .facts
            .iter()
            .chain(goals.clone().flat_map(|goal| &goal.when));
        let mut slots: BTreeSet<usize> = facts
            .flat_map(|fact| {
                let than = match fact.than {
                    Source::Slot(slot) => Some(slot),
                    Source::Fixed(_) => None,
                };
                std::iter::once(fact.slot).chain(than)
            })
            .collect();
        slots.extend(goals.filter_map(|goal| match goal.priority {
            Source::Slot(slot) => Some(slot),
            Source::Fixed(_) => None,
        }));
        slots
    }

    /// What each goal would come to with `memory`, the most important first,
    /// with `metres` to what a value holds. Condition graphs are taken to
    /// allow their actions, as only a game can ask them.
    pub fn try_it(&self, memory: &[Value], metres: &BTreeMap<usize, f64>) -> Vec<Tried> {
        let costs: Vec<u32> = self
            .actions
            .iter()
            .map(|action| {
                let metres = action.near.and_then(|(slot, _)| metres.get(&slot).copied());
                action.cost_at(metres)
            })
            .collect();
        let mut planner = plan::Planner::default();
        self.by_priority(memory)
            .into_iter()
            .map(|goal| {
                let outcome = if !self.applies(goal, memory) {
                    Outcome::DoesNotApply
                } else if self.goals[goal].wants & !self.state(memory) == 0 {
                    Outcome::Holds
                } else {
                    match self.search_for(&mut planner, goal, memory, u32::MAX, &costs) {
                        Ok(way) => Outcome::Plan {
                            cost: way.iter().map(|&n| costs[n as usize]).sum(),
                            cards: way.iter().map(|&n| self.actions[n as usize].card).collect(),
                        },
                        Err(why) => Outcome::NoPlan(why),
                    }
                };
                Tried { goal, outcome }
            })
            .collect()
    }

    /// The search for `goal` from `memory`.
    pub fn search_for(
        &self,
        planner: &mut plan::Planner,
        goal: usize,
        memory: &[Value],
        usable: u32,
        costs: &[u32],
    ) -> Result<Vec<u8>, plan::NoPlan> {
        planner.plan(
            &self.search,
            self.goals[goal].wants,
            self.state(memory),
            usable,
            costs,
        )
    }
}

impl Building<'_> {
    /// Lay out the Plan card `index`, whose children are laid out.
    pub(super) fn plan(&mut self, file: &File, node: &Node, full: &str, index: usize) -> What {
        let mut spec = PlanSpec {
            takes_over: !matches!(
                node.settings.get("takes_over"),
                Some(Input::Fixed(Json::String(no))) if no == "no"
            ),
            ..PlanSpec::default()
        };
        if node.goals.len() > GOALS {
            self.problem(Some(full), format!("a plan has at most {GOALS} goals"));
        }
        let children = self.tree.cards[index].children.clone();
        if children.len() > ACTIONS {
            self.problem(Some(full), format!("a plan has at most {ACTIONS} actions"));
        }
        for goal in node.goals.iter().take(GOALS) {
            let name = if goal.name.is_empty() {
                &goal.id
            } else {
                &goal.name
            };
            let priority = self
                .input(file, full, name, &goal.priority, None)
                .unwrap_or(Source::Fixed(Value::None));
            let when = goal
                .when
                .iter()
                .filter_map(|condition| self.fact(file, full, condition))
                .collect();
            let mut wants = 0;
            for condition in &goal.wants {
                if let Some(fact) = self.fact(file, full, condition) {
                    wants |= self.number(&mut spec, full, fact);
                }
            }
            if goal.wants.is_empty() {
                self.problem(Some(full), format!("the goal `{name}` wants nothing"));
            }
            spec.goals.push(GoalSpec {
                id: goal.id.clone(),
                name: name.clone(),
                priority,
                when,
                wants,
            });
        }
        // What the actions need are facts too, before any effect is weighed.
        let mut needs = Vec::new();
        for &card in children.iter().take(ACTIONS) {
            let tests = self.tree.cards[card].tests.clone();
            let id = self.tree.cards[card].id.clone();
            let mut need = 0;
            for (test, on_change) in tests {
                if on_change != OnChange::Nothing {
                    self.problem(
                        Some(&id),
                        "an action's conditions are not watched; \
                        the plan is, so leave \"when it changes\" at nothing",
                    );
                }
                if let Test::Compare { slot, is, than } = test {
                    need |= self.number(&mut spec, &id, Fact { slot, is, than });
                }
            }
            needs.push(need);
        }
        for (&card, needs) in children.iter().zip(needs) {
            let action = self.action(file, &spec, card);
            let mut search = Action {
                needs,
                ..Action::default()
            };
            for effect in &action.effects {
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
            spec.actions.push(action);
            spec.search.push(search);
        }
        self.useless(&spec, full);
        What::Plan(std::sync::Arc::new(spec))
    }

    /// A comparison of a goal.
    fn fact(&mut self, file: &File, full: &str, condition: &Condition) -> Option<Fact> {
        if condition.graph.is_some() {
            self.problem(
                Some(full),
                "a goal compares memory values; a condition graph belongs on an action",
            );
            return None;
        }
        match self.condition(file, condition, full, None)? {
            (Test::Compare { slot, is, than }, _) => Some(Fact { slot, is, than }),
            (Test::Graph { .. }, _) => None,
        }
    }

    /// The bit of `fact`, which joins the card's facts.
    fn number(&mut self, spec: &mut PlanSpec, full: &str, fact: Fact) -> u64 {
        if let Some(n) = spec.facts.iter().position(|known| *known == fact) {
            return 1 << n;
        }
        if spec.facts.len() == FACTS {
            self.problem(
                Some(full),
                format!("a plan looks at no more than {FACTS} different comparisons"),
            );
            return 0;
        }
        let value = &self.tree.memory[fact.slot];
        // Not set is neither yes nor no.
        if value.value_type == ValueType::YesNo
            && !value.default.is_set()
            && value.sense.is_none()
            && !matches!(fact.is, Is::Set | Is::NotSet)
        {
            let name = value.name.clone();
            self.warn(
                full,
                format!("`{name}` begins as neither yes nor no, so give it a default"),
            );
        }
        spec.facts.push(fact);
        1 << (spec.facts.len() - 1)
    }

    fn action(&mut self, file: &File, spec: &PlanSpec, card: usize) -> ActionSpec {
        let (full, kind, limits) = {
            let card = &self.tree.cards[card];
            (card.id.clone(), card.kind.clone(), card.limits.clone())
        };
        let is_task = kind == kinds::GRAPH
            || kinds::kind(&kind).is_some_and(|kind| kind.group == kinds::Group::Task)
                && kind != kinds::RUN_BEHAVIOR;
        if !is_task {
            self.problem(Some(&full), "an action of a plan is a task");
        }
        if limits.repeat.is_some() || limits.invert || limits.ignore_failure {
            self.problem(
                Some(&full),
                "the planner decides what an action's end means, so it takes no repeat, \
                 invert or ignore failure",
            );
        }
        let id = full.strip_prefix(file.prefix).unwrap_or(&full);
        let data: ActionData = file
            .behavior
            .nodes
            .get(id)
            .and_then(|node| node.action.clone())
            .unwrap_or_default();
        if data.effects.is_empty() {
            self.warn(&full, "it changes nothing, so no plan takes it");
        }
        if data.cost == 0 {
            self.problem(Some(&full), "a cost is 1 or more");
        }
        let near = data.near.as_ref().and_then(|near| {
            let Some(&slot) = file.slots.get(&near.value) else {
                self.problem(Some(&full), "its cost uses a memory value that is gone");
                return None;
            };
            let value_type = self.tree.memory[slot].value_type;
            if !matches!(value_type, ValueType::Object | ValueType::Position) {
                self.problem(
                    Some(&full),
                    "its cost grows with the way to an object or a position",
                );
                return None;
            }
            Some((slot, near.per_metre.max(0.0)))
        });
        let effects = data
            .effects
            .iter()
            .filter_map(|effect| self.effect(file, spec, &full, effect))
            .collect();
        ActionSpec {
            card,
            cost: data.cost.max(1),
            near,
            effects,
        }
    }

    fn effect(
        &mut self,
        file: &File,
        spec: &PlanSpec,
        full: &str,
        effect: &Effect,
    ) -> Option<EffectSpec> {
        let Some(&slot) = file.slots.get(&effect.value) else {
            self.problem(Some(full), "it changes a memory value that is gone");
            return None;
        };
        let (name, value_type, sensed) = {
            let value = &self.tree.memory[slot];
            (value.name.clone(), value.value_type, value.sense.is_some())
        };
        let change = match effect.does {
            Does::Clear => Change::To(Value::None),
            Does::Fill => Change::Fill,
            Does::Add => {
                self.problem(Some(full), format!("only a Task Network adds to `{name}`"));
                return None;
            }
            Does::Set => {
                let to = effect
                    .to
                    .as_ref()
                    .map(|json| Value::read(value_type, json))
                    .unwrap_or_default();
                if !to.is_set() {
                    self.problem(
                        Some(full),
                        format!("it sets `{name}` to nothing it can hold"),
                    );
                    return None;
                }
                Change::To(fit(to, &self.tree, slot))
            }
        };
        if effect.made == Made::Written {
            if sensed {
                self.problem(
                    Some(full),
                    format!(
                        "a sense keeps `{name}`, so the planner cannot write it: expect or hope it"
                    ),
                );
            }
            if change == Change::Fill {
                self.problem(
                    Some(full),
                    format!("nobody knows what to write into `{name}`: expect or hope it"),
                );
            }
        }
        let compared = spec.facts.iter().any(
            |fact| matches!(fact.than, Source::Slot(than) if than == slot || fact.slot == slot),
        );
        if compared {
            self.problem(
                Some(full),
                format!(
                    "`{name}` is compared with another memory value, which no plan can foresee"
                ),
            );
        }
        Some(EffectSpec {
            slot,
            change,
            made: effect.made,
            within: effect.within.unwrap_or(EXPECTED_WITHIN).max(0.0),
            until_plan_ends: effect.made == Made::Written && effect.keep == Keep::Plan,
        })
    }

    /// Warn of goals nothing reaches and actions no goal can use.
    fn useless(&mut self, spec: &PlanSpec, full: &str) {
        let adds = spec.search.iter().fold(0, |all, action| all | action.adds);
        for goal in &spec.goals {
            if goal.wants & !adds != 0 {
                self.warn(full, format!("no action reaches the goal `{}`", goal.name));
            }
        }
        let mut wanted = spec.goals.iter().fold(0, |all, goal| all | goal.wants);
        loop {
            let before = wanted;
            for action in &spec.search {
                if action.adds & wanted != 0 {
                    wanted |= action.needs;
                }
            }
            if wanted == before {
                break;
            }
        }
        for (action, search) in spec.actions.iter().zip(&spec.search) {
            if !action.effects.is_empty() && search.adds & wanted == 0 {
                let id = self.tree.cards[action.card].id.clone();
                self.warn(&id, "nothing it changes is of use to a goal");
            }
        }
    }
}
