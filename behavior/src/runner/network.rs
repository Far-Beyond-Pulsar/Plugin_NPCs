//! How a Task Network card runs: decomposing its first Task, taking the steps
//! of the plan in turn and planning again when something outside the plan
//! makes it no longer the right one.
//!
//! The card's children are its steps, one for each the search knows, in the
//! same order.
//!
//! What the NPC saw when it last looked is kept in [`Memo::seen`]. What the
//! planner writes itself is put there at once, so that only what others change
//! is looked at.

use std::sync::Arc;

use super::steps::{Book, LEFT_OUT};
use super::{Did, Due, Given, Host, Replan, Runner, Source, Test, Value, What, Work};
use crate::htn::{self, Way};
use crate::tree::{Change, NetworkSpec};

/// A plan being carried out.
#[derive(Clone, Debug)]
pub struct NetworkPlan {
    /// The steps, by their number under the card.
    pub way: Vec<u8>,
    /// The one being taken.
    pub at: usize,
    /// Which method was taken of each Task ([`htn::Way::record`]).
    record: Vec<u8>,
    /// The step is done, and what it was expected to bring about has until
    /// then.
    waits: Option<f64>,
}

/// What is remembered of a Task Network card from one run of it to the next.
#[derive(Clone, Debug, Default)]
pub(super) struct Memo {
    plan: Option<NetworkPlan>,
    book: Book,
    seen: htn::State,
    /// What the step being taken was given when it was started.
    given: Given,
    /// What it last planned from, to say why it plans as it does.
    from: Option<(htn::State, htn::Usable)>,
}

/// The parts of a state that one memory value is behind.
#[derive(Clone, Copy)]
enum Part {
    Fact(usize),
    Counter(usize),
    Operand(usize),
}

/// Every part of a state with the slot it is read from. A comparison of two
/// values is in it for both.
fn parts(spec: &NetworkSpec) -> impl Iterator<Item = (Part, usize)> + '_ {
    let slot = |from: &Source| match from {
        Source::Slot(slot) => Some(*slot),
        Source::Fixed(_) => None,
    };
    let facts = spec.facts.iter().enumerate();
    let compared = facts
        .clone()
        .filter_map(move |(n, fact)| Some((Part::Fact(n), slot(&fact.than)?)));
    facts
        .map(|(n, fact)| (Part::Fact(n), fact.slot))
        .chain(compared)
        .chain(
            spec.counters
                .iter()
                .enumerate()
                .map(|(n, &slot)| (Part::Counter(n), slot)),
        )
        .chain(
            spec.operands
                .iter()
                .enumerate()
                .filter_map(move |(n, from)| Some((Part::Operand(n), slot(from)?))),
        )
}

/// Make `part` of `to` what it is in `from`.
fn take(to: &mut htn::State, from: &htn::State, part: Part) {
    match part {
        Part::Fact(n) => {
            let bit = 1u64 << n;
            to.sim.facts = (to.sim.facts & !bit) | (from.sim.facts & bit);
        }
        Part::Counter(n) => to.sim.counters[n] = from.sim.counters[n],
        Part::Operand(n) => {
            if let (Some(to), Some(from)) = (to.operands.get_mut(n), from.operands.get(n)) {
                *to = *from;
            }
        }
    }
}

fn differs(a: &htn::State, b: &htn::State, part: Part) -> bool {
    match part {
        Part::Fact(n) => (a.sim.facts ^ b.sim.facts) & (1u64 << n) != 0,
        Part::Counter(n) => a.sim.counters[n] != b.sim.counters[n],
        Part::Operand(n) => a.operands.get(n) != b.operands.get(n),
    }
}

impl Runner {
    pub(super) fn is_network(&self, card: usize) -> bool {
        matches!(self.tree.cards[card].what, What::Network { .. })
    }

    fn network_spec(&self, card: usize) -> Option<Arc<NetworkSpec>> {
        match &self.tree.cards.get(card)?.what {
            What::Network { spec, .. } => Some(spec.clone()),
            _ => None,
        }
    }

    fn network_memo(&mut self, card: usize) -> &mut Memo {
        self.networks.entry(card).or_default()
    }

    /// The plan the Task Network card `card` carries out.
    pub fn network_plan_of(&self, card: usize) -> Option<&NetworkPlan> {
        self.networks.get(&card)?.plan.as_ref()
    }

    /// Each way the Task Network card `card` looked at when it last planned, and
    /// what stopped it. It searches again to say so: only for whoever watches.
    pub fn network_trace_of(&self, card: usize) -> Option<Vec<htn::Tried>> {
        let (state, usable) = self.networks.get(&card)?.from.as_ref()?;
        Some(self.network_spec(card)?.trace_from(state, *usable).1)
    }

    /// The Tasks and methods, by their cards, that led to the step which the
    /// Task Network card `card` is taking, the outermost first.
    pub fn network_way_of(&self, card: usize) -> Vec<&str> {
        let plan = self.network_plan_of(card);
        let (Some(plan), What::Network { spec, .. }) = (plan, &self.tree.cards[card].what) else {
            return Vec::new();
        };
        let laid = spec.search.laid(&plan.record);
        let around = laid.around.get(plan.at).into_iter().flatten();
        let cards = around.flat_map(|method| {
            let mut tasks = spec.search.tasks.iter().zip(&spec.tasks);
            let task = tasks.find(|(methods, _)| methods.contains(method));
            let task = task.map(|(_, task)| task.card.as_str());
            let method = spec.methods[usize::from(*method)].card.as_str();
            task.into_iter().chain([method])
        });
        cards.collect()
    }

    /// The tree card of step `n`.
    fn step_card(&self, card: usize, n: u8) -> usize {
        self.tree.cards[card].children[usize::from(n)]
    }

    fn halt_steps(&mut self, card: usize, but: Option<usize>, host: &mut dyn Host) {
        let tree = self.tree.clone();
        for &child in &tree.cards[card].children {
            if Some(child) != but {
                self.halt(child, host);
            }
        }
    }

    /// The methods and steps that may be planned with now.
    fn network_usable(
        &mut self,
        card: usize,
        spec: &NetworkSpec,
        host: &mut dyn Host,
    ) -> htn::Usable {
        let now = self.now;
        let left_out = self.network_memo(card).book.left_out;
        let tree = self.tree.clone();
        let mut usable = htn::Usable::default();
        for (n, method) in spec.methods.iter().enumerate() {
            let may = method
                .graphs
                .iter()
                .all(|(graph, params)| host.ask(graph, &self.given(params)));
            if !may {
                usable.methods &= !(1 << n);
            }
        }
        for (n, &child) in tree.cards[card].children.iter().enumerate() {
            let may = left_out[n] <= now
                && self.is_cool(child)
                && tree.cards[child].tests.iter().all(|(test, _)| match test {
                    Test::Graph { graph, params } => host.ask(graph, &self.given(params)),
                    Test::Compare { .. } => true,
                });
            if !may {
                usable.steps &= !(1 << n);
            }
        }
        usable
    }

    /// The plan from `state`: a kept one, or a search. Nothing when there have
    /// been too many searches.
    fn found(
        &mut self,
        card: usize,
        spec: &NetworkSpec,
        state: &htn::State,
        usable: htn::Usable,
        host: &mut dyn Host,
    ) -> Option<crate::tree::Found> {
        if let Some(found) = spec.kept(state, usable) {
            return Some(found);
        }
        let now = self.now;
        if !self.network_memo(card).book.may_search(now) {
            return None;
        }
        let mut found = None;
        host.search(&mut || found = Some(spec.search_from(state.clone(), usable)));
        found
    }

    /// Plan, and begin on the first step, or end the card. A step that the new
    /// plan begins with goes on if it runs with the same values.
    pub(super) fn decompose_anew(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.network_spec(card) else {
            return;
        };
        let memo = self.network_memo(card);
        let was = memo.plan.take().filter(|plan| plan.waits.is_none());
        let given = std::mem::take(&mut memo.given);
        let running = was
            .map(|plan| self.step_card(card, plan.way[plan.at]))
            .filter(|&child| self.states[child].active);
        let scoped = std::mem::take(&mut self.network_memo(card).book.scoped);
        self.set_back(scoped);

        let state = spec.state(&self.memory);
        let usable = self.network_usable(card, &spec, host);
        let Some(found) = self.found(card, &spec, &state, usable, host) else {
            self.halt_steps(card, None, host);
            self.rest_from_searching(card);
            return;
        };
        self.network_memo(card).from = Some((state.clone(), usable));
        let way = match &*found {
            Ok(way) => way,
            Err(why) => {
                self.halt_steps(card, None, host);
                self.note(card, Did::NoWay { why: *why });
                self.wake_network(card);
                self.work.push(Work::End(card, false));
                return;
            }
        };
        if way.steps.is_empty() {
            // Nothing to do is done. It counts as a search, or a card that
            // repeats would be done without end.
            self.halt_steps(card, None, host);
            let now = self.now;
            if self.network_memo(card).book.may_search(now) {
                self.work.push(Work::End(card, true));
            } else {
                self.rest_from_searching(card);
            }
            return;
        }
        let running = running.map(|child| (child, given));
        self.begin_network(card, state, way, running, host);
    }

    fn begin_network(
        &mut self,
        card: usize,
        state: htn::State,
        way: &Way,
        running: Option<(usize, Given)>,
        host: &mut dyn Host,
    ) {
        let tree = self.tree.clone();
        let first = self.step_card(card, way.steps[0]);
        let given = self.given(&tree.cards[first].inputs);
        let goes_on = running.is_some_and(|(child, was)| child == first && was == given);
        self.halt_steps(card, goes_on.then_some(first), host);
        let memo = self.network_memo(card);
        memo.seen = state;
        memo.given = given;
        memo.plan = Some(NetworkPlan {
            way: way.steps.clone(),
            record: way.record.clone(),
            at: 0,
            waits: None,
        });
        let steps = way.steps.len();
        self.note(card, Did::Decomposed { steps });
        if !goes_on {
            self.work.push(Work::Start(first));
        }
    }

    /// A card that had no plan is looked at again when a step left out or
    /// resting comes back, which changes no memory value.
    fn wake_network(&mut self, card: usize) {
        let now = self.now;
        let left_out = self.network_memo(card).book.left_out;
        let next = self.tree.cards[card]
            .children
            .iter()
            .enumerate()
            .flat_map(|(n, &child)| [left_out[n], self.states[child].cool])
            .filter(|&at| at > now)
            .min_by(f64::total_cmp);
        if let Some(at) = next {
            self.retry_at(card, at);
        }
    }

    fn replan_network(&mut self, card: usize, cause: Replan, host: &mut dyn Host) {
        self.note(card, Did::Replanned { cause });
        self.decompose_anew(card, host);
    }

    /// The step could not begin.
    pub(super) fn network_step_refused(&mut self, card: usize, host: &mut dyn Host) {
        if self.states[card].active {
            self.replan_network(card, Replan::Refused, host);
        }
    }

    /// The step's task ended.
    pub(super) fn network_step_ended(
        &mut self,
        card: usize,
        child: usize,
        ok: bool,
        host: &mut dyn Host,
    ) {
        let Some(spec) = self.network_spec(card) else {
            return;
        };
        if !self.states[card].active {
            return;
        }
        let Some(n) = self
            .network_plan_of(card)
            .map(|plan| plan.way[plan.at])
            .filter(|&n| self.step_card(card, n) == child)
        else {
            return;
        };
        if !ok {
            self.leave_step_out(card, n);
            self.replan_network(card, Replan::Failed, host);
            return;
        }
        let step = &spec.steps[usize::from(n)];
        for &(slot, by) in &step.adds {
            let had = self.memory[slot].number().unwrap_or_default() as i64;
            self.set(slot, Value::Integer(had.saturating_add(by)));
        }
        let mut scoped = std::mem::take(&mut self.network_memo(card).book.scoped);
        let waits = self.write_effects(&step.effects, &mut scoped);
        self.network_memo(card).book.scoped = scoped;

        // What the planner wrote is nothing it has to look at.
        let now_is = spec.state(&self.memory);
        let written = |slot: usize| {
            step.adds.iter().any(|&(added, _)| added == slot)
                || step.effects.iter().any(|effect| {
                    effect.slot == slot
                        && effect.made == crate::document::Made::Written
                        && matches!(effect.change, Change::To(_))
                })
        };
        let seen = &mut self.network_memo(card).seen;
        for (part, slot) in parts(&spec) {
            if written(slot) {
                take(seen, &now_is, part);
            }
        }

        match waits {
            Some(seconds) => {
                let until = self.now + seconds;
                if let Some(plan) = &mut self.network_memo(card).plan {
                    plan.waits = Some(until);
                }
                self.timer(seconds, card, Due::Expected);
            }
            None => {
                self.next_network_step(card, &spec, host);
            }
        }
    }

    fn leave_step_out(&mut self, card: usize, n: u8) {
        let until = self.now + LEFT_OUT;
        self.network_memo(card).book.left_out[usize::from(n)] = until;
        self.note(self.step_card(card, n), Did::LeftOut);
    }

    /// On to the step after the one that is done; false when there is no plan
    /// to go on with any more.
    fn next_network_step(&mut self, card: usize, spec: &NetworkSpec, host: &mut dyn Host) -> bool {
        let Some(plan) = self.network_plan_of(card).cloned() else {
            return false;
        };
        let at = plan.at + 1;
        let Some(&n) = plan.way.get(at) else {
            // Done, whether or not what was hoped for came true.
            self.network_memo(card).plan = None;
            self.work.push(Work::End(card, true));
            return false;
        };
        let state = spec.state(&self.memory);
        let mut may = spec.search.step_holds(n, &state.sim, &state.operands);
        // The graphs of the methods it goes into are asked again.
        for (method, before) in spec.search.laid(&plan.record).entered {
            if before == at {
                let graphs = &spec.methods[usize::from(method)].graphs;
                may &= graphs
                    .iter()
                    .all(|(graph, params)| host.ask(graph, &self.given(params)));
            }
        }
        if !may {
            self.replan_network(card, Replan::Refused, host);
            return self.network_plan_of(card).is_some();
        }
        let next = self.step_card(card, n);
        let tree = self.tree.clone();
        let given = self.given(&tree.cards[next].inputs);
        let memo = self.network_memo(card);
        memo.given = given;
        if let Some(plan) = &mut memo.plan {
            (plan.at, plan.waits) = (at, None);
        }
        self.work.push(Work::Start(next));
        true
    }

    /// Something a running Task Network card reads has changed.
    pub(super) fn network_looks(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.network_spec(card) else {
            return;
        };
        let Some(plan) = self.network_plan_of(card) else {
            return;
        };
        if plan.waits.is_some() {
            let step = &spec.steps[usize::from(plan.way[plan.at])];
            if !self.all_brought(&step.effects) || !self.next_network_step(card, &spec, host) {
                return;
            }
        }
        self.judge(card, &spec, host);
    }

    /// Whether the change to `slot` is one the plan was to bring about: an
    /// expected or hoped effect of a step run or running.
    fn is_own(&self, spec: &NetworkSpec, plan: &NetworkPlan, slot: usize) -> bool {
        plan.way[..=plan.at].iter().any(|&n| {
            spec.steps[usize::from(n)].effects.iter().any(|effect| {
                effect.slot == slot
                    && effect.made != crate::document::Made::Written
                    && self.is_brought(slot, &effect.change)
            })
        })
    }

    /// Plan again if something outside the plan changed so that it has to.
    fn judge(&mut self, card: usize, spec: &NetworkSpec, host: &mut dyn Host) {
        let Some(plan) = self.network_plan_of(card).cloned() else {
            return;
        };
        let after = spec.state(&self.memory);
        let seen = self.network_memo(card).seen.clone();
        if after == seen {
            return;
        }
        // The state as it would be with only the plan's own changes.
        let mut before = after.clone();
        for (part, slot) in parts(spec) {
            if differs(&seen, &after, part) && !self.is_own(spec, &plan, slot) {
                take(&mut before, &seen, part);
            }
        }
        if before == after {
            self.network_memo(card).seen = after;
            return;
        }
        if !still_works(spec, &plan, &after) || turned_false(spec, &plan, &before, &after) {
            self.replan_network(card, Replan::Changed, host);
            return;
        }
        let usable = self.network_usable(card, spec, host);
        let now_found = self.found(card, spec, &after, usable, host);
        let was_found = self.found(card, spec, &before, usable, host);
        let (Some(now_found), Some(was_found)) = (now_found, was_found) else {
            // Looked at again once it may search, for nothing may change.
            self.retry_at(card, self.now + 1.0);
            return;
        };
        let higher = now_found.as_ref().as_ref().is_ok_and(|way| {
            way.record < plan.record
                && was_found
                    .as_ref()
                    .as_ref()
                    .ok()
                    .is_none_or(|was| way.record < was.record)
        });
        if higher {
            self.replan_network(card, Replan::Higher, host);
        } else {
            self.network_memo(card).seen = after;
        }
    }

    /// What a step was expected to bring about has had its time.
    pub(super) fn network_expected_by_now(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.network_spec(card) else {
            return;
        };
        let Some(plan) = self.network_plan_of(card) else {
            return;
        };
        if !self.states[card].active || plan.waits.is_none_or(|until| until > self.now) {
            return;
        }
        let n = plan.way[plan.at];
        // It may have come in the very update its time ran out.
        if self.all_brought(&spec.steps[usize::from(n)].effects) {
            self.next_network_step(card, &spec, host);
            return;
        }
        self.leave_step_out(card, n);
        self.replan_network(card, Replan::NotBrought, host);
    }

    /// Whether the Task Network card `card` could be begun now with something
    /// to do.
    pub(super) fn can_decompose(&mut self, card: usize, host: &mut dyn Host) -> bool {
        let Some(spec) = self.network_spec(card) else {
            return false;
        };
        let state = spec.state(&self.memory);
        let usable = self.network_usable(card, &spec, host);
        let Some(found) = self.found(card, &spec, &state, usable, host) else {
            // Nothing may change again, so it is asked once more by itself.
            self.retry_at(card, self.now + 1.0);
            return false;
        };
        match &*found {
            Ok(way) => !way.steps.is_empty(),
            Err(_) => {
                self.wake_network(card);
                false
            }
        }
    }

    /// A Task Network card no longer runs.
    pub(super) fn network_left(&mut self, card: usize) {
        if let Some(memo) = self.networks.get_mut(&card) {
            memo.plan = None;
            let scoped = std::mem::take(&mut memo.book.scoped);
            self.set_back(scoped);
            self.states[card].held = false;
        }
    }
}

/// Whether the rest of the plan can still be taken from `state`: the needs of
/// the running step and of each after it, and the conditions of each method
/// not yet entered. What the running step's own effect ends is no need of it
/// any more.
fn still_works(spec: &NetworkSpec, plan: &NetworkPlan, state: &htn::State) -> bool {
    let network = &spec.search;
    let n = plan.way[plan.at];
    let running = &network.steps[usize::from(n)];
    let mut needs_hold = running.needs.facts & !state.sim.facts & !running.removes == 0;
    needs_hold &= running.needs.checks.iter().all(|check| {
        running
            .counts
            .iter()
            .any(|&(counter, _)| counter == check.counter)
            || check.holds(&state.sim, &state.operands)
    });
    if !needs_hold {
        return false;
    }
    let laid = network.laid(&plan.record);
    let mut sim = running.apply(state.sim);
    for at in plan.at + 1..=plan.way.len() {
        let entered = laid.entered.iter().filter(|(_, before)| *before == at);
        for &(method, _) in entered {
            if !network.method_holds(method, &sim, &state.operands) {
                return false;
            }
        }
        if let Some(&n) = plan.way.get(at) {
            if !network.step_holds(n, &sim, &state.operands) {
                return false;
            }
            sim = network.steps[usize::from(n)].apply(sim);
        }
    }
    true
}

/// Whether a condition of a method around the running step held in `before`
/// and does not in `after`.
fn turned_false(
    spec: &NetworkSpec,
    plan: &NetworkPlan,
    before: &htn::State,
    after: &htn::State,
) -> bool {
    let network = &spec.search;
    let laid = network.laid(&plan.record);
    laid.around.get(plan.at).is_some_and(|around| {
        around.iter().any(|&method| {
            network.method_holds(method, &before.sim, &before.operands)
                && !network.method_holds(method, &after.sim, &after.operands)
        })
    })
}
