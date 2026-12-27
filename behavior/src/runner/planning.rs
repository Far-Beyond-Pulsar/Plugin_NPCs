//! How a Plan card runs: choosing a goal, taking its actions in turn and
//! planning again when the world is not as the plan has it.

use super::{Did, Due, Host, Runner, Test, Value, What, Work};
use crate::document::Made;
use crate::plan::{self, NoPlan};
use crate::tree::{Change, PlanSpec};

/// Seconds an action that failed is planned without.
pub const LEFT_OUT: f64 = 5.0;
/// Searches one NPC may make for a card in a second.
pub const SEARCHES: usize = 4;
/// Seconds a card rests that had to search more often than that.
const RESTS: f64 = 5.0;

/// Why a plan was made anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replan {
    /// What it knows changed, and the plan no longer reaches its goal.
    Changed,
    /// A goal of higher priority can be planned.
    Higher,
    /// The step failed.
    Failed,
    /// The step could not begin.
    Refused,
    /// What the step was expected to bring about did not come.
    NotBrought,
    /// The plan was taken to its end, and the goal does not hold.
    NotReached,
}

/// A plan being carried out.
#[derive(Clone, Debug)]
pub struct Plan {
    pub goal: usize,
    /// The actions, by their number under the card.
    pub way: Vec<u8>,
    /// The one being taken.
    pub at: usize,
    /// The step is done, and what it was expected to bring about has until
    /// then.
    waits: Option<f64>,
    /// When the step began.
    began: f64,
}

/// What is remembered of a Plan card from one run of it to the next.
#[derive(Clone, Debug)]
pub(super) struct Memo {
    plan: Option<Plan>,
    /// Until when each action is planned without.
    left_out: [f64; plan::ACTIONS],
    searched: [f64; SEARCHES],
    /// The state and usable actions of a goal's last failed search, and why
    /// it failed.
    failed: Vec<Option<(u64, u32, NoPlan)>>,
    /// Values written for as long as the plan lasts.
    scoped: Vec<usize>,
    /// What was found when asking whether the card could begin, so that
    /// beginning does not search again: when, from what, and the plan.
    ready: Option<(f64, u64, u32, usize, Vec<u8>)>,
}

impl Memo {
    fn new(spec: &PlanSpec) -> Self {
        Self {
            plan: None,
            left_out: [0.0; plan::ACTIONS],
            searched: [f64::NEG_INFINITY; SEARCHES],
            failed: vec![None; spec.goals.len()],
            scoped: Vec::new(),
            ready: None,
        }
    }

    /// Note a search at `now`; false when there have been too many.
    fn may_search(&mut self, now: f64) -> bool {
        let oldest = &mut self.searched[0];
        if now - *oldest < 1.0 {
            return false;
        }
        *oldest = now;
        self.searched.rotate_left(1);
        true
    }
}

/// What a search over the goals came to.
enum Chosen {
    Plan(usize, Vec<u8>),
    /// Every goal that applies holds.
    Nothing,
    /// A goal applies and does not hold, and has no plan.
    NoWay,
    TooOften,
}

impl Runner {
    fn spec(&self, card: usize) -> Option<std::sync::Arc<PlanSpec>> {
        match &self.tree.cards.get(card)?.what {
            What::Plan(spec) => Some(spec.clone()),
            _ => None,
        }
    }

    fn memo(&mut self, card: usize, spec: &PlanSpec) -> &mut Memo {
        self.memos.entry(card).or_insert_with(|| Memo::new(spec))
    }

    /// The plan the Plan card `card` carries out.
    pub fn plan_of(&self, card: usize) -> Option<&Plan> {
        self.memos.get(&card)?.plan.as_ref()
    }

    /// Why the last search for a goal of `card` found nothing.
    pub fn no_plan(&self, card: usize, goal: usize) -> Option<NoPlan> {
        let failed = self.memos.get(&card)?.failed.get(goal)?;
        failed.map(|(.., why)| why)
    }

    /// The actions that may be planned with now.
    fn usable(&mut self, card: usize, spec: &PlanSpec, host: &mut dyn Host) -> u32 {
        let now = self.now;
        let left_out = self.memo(card, spec).left_out;
        let tree = self.tree.clone();
        let mut usable = 0;
        for (n, action) in spec.actions.iter().enumerate() {
            let may = left_out[n] <= now
                && self.is_cool(action.card)
                && tree.cards[action.card]
                    .tests
                    .iter()
                    .all(|(test, _)| match test {
                        Test::Graph { graph, params } => host.ask(graph, &self.given(params)),
                        Test::Compare { .. } => true,
                    });
            usable |= u32::from(may) << n;
        }
        usable
    }

    fn costs(&self, spec: &PlanSpec, host: &mut dyn Host) -> Vec<u32> {
        spec.actions
            .iter()
            .map(|action| {
                let metres = action
                    .near
                    .and_then(|(slot, _)| host.distance(&self.memory[slot]));
                action.cost_at(metres)
            })
            .collect()
    }

    /// The most important goal that can be planned, of those above
    /// `above`.
    fn choose(&mut self, card: usize, spec: &PlanSpec, above: f64, host: &mut dyn Host) -> Chosen {
        let state = spec.state(&self.memory);
        let goals: Vec<usize> = spec
            .by_priority(&self.memory)
            .into_iter()
            .take_while(|&goal| spec.priority(goal, &self.memory) > above)
            .filter(|&goal| {
                spec.applies(goal, &self.memory) && spec.goals[goal].wants & !state != 0
            })
            .collect();
        if goals.is_empty() {
            return Chosen::Nothing;
        }
        let usable = self.usable(card, spec, host);
        let known = |memo: &Memo, goal: usize| {
            memo.failed[goal].is_some_and(|(was, with, _)| (was, with) == (state, usable))
        };
        let now = self.now;
        let memo = self.memo(card, spec);
        if let Some((at, was, with, goal, way)) = &memo.ready
            && (*at, *was, *with) == (now, state, usable)
            && goals.first() == Some(goal)
        {
            return Chosen::Plan(*goal, way.clone());
        }
        if goals.iter().all(|&goal| known(memo, goal)) {
            return Chosen::NoWay;
        }
        if !memo.may_search(now) {
            return Chosen::TooOften;
        }
        let costs = self.costs(spec, host);
        for goal in goals {
            if known(self.memo(card, spec), goal) {
                continue;
            }
            let mut found = Err(NoPlan::NoOrder);
            let planner = &mut self.planner;
            host.search(&mut || {
                let wants = spec.goals[goal].wants;
                found = planner.plan(&spec.search, wants, state, usable, &costs);
            });
            let memo = self.memo(card, spec);
            match found {
                Ok(way) => {
                    memo.failed[goal] = None;
                    memo.ready = Some((now, state, usable, goal, way.clone()));
                    return Chosen::Plan(goal, way);
                }
                Err(why) => {
                    memo.failed[goal] = Some((state, usable, why));
                    self.note(card, Did::NoPlan { goal, why });
                }
            }
        }
        Chosen::NoWay
    }

    /// Forget what was written for the plan's sake.
    fn put_back(&mut self, card: usize) {
        let Some(memo) = self.memos.get_mut(&card) else {
            return;
        };
        for slot in std::mem::take(&mut memo.scoped) {
            let default = self.tree.memory[slot].default.clone();
            self.set(slot, default);
        }
    }

    /// Choose a goal and begin on it, or end the card.
    pub(super) fn plan_anew(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.spec(card) else {
            return;
        };
        // With no goal left after a plan the card has done its work; with
        // none to begin with it has nothing to do, and fails.
        let had = self.memo(card, &spec).plan.take().is_some();
        self.put_back(card);
        match self.choose(card, &spec, f64::NEG_INFINITY, host) {
            Chosen::Plan(goal, way) => self.begin_plan(card, &spec, goal, way),
            Chosen::Nothing => self.work.push(Work::End(card, had)),
            Chosen::NoWay => {
                self.wake_when_usable(card, &spec);
                self.work.push(Work::End(card, false));
            }
            Chosen::TooOften => {
                self.note(card, Did::TooBusy);
                self.states[card].cool = self.now + RESTS;
                self.states[card].held = false;
                self.timer(RESTS, card, Due::Cooled);
                self.work.push(Work::End(card, false));
            }
        }
    }

    fn begin_plan(&mut self, card: usize, spec: &PlanSpec, goal: usize, way: Vec<u8>) {
        let first = spec.actions[way[0] as usize].card;
        let steps = way.len();
        let began = self.now;
        let memo = self.memo(card, spec);
        memo.ready = None;
        memo.plan = Some(Plan {
            goal,
            way,
            at: 0,
            waits: None,
            began,
        });
        self.note(card, Did::Planned { goal, steps });
        self.work.push(Work::Start(first));
    }

    /// A card that had no plan is looked at again when an action left out or
    /// resting comes back, which changes no memory value.
    fn wake_when_usable(&mut self, card: usize, spec: &PlanSpec) {
        let now = self.now;
        let left_out = self.memo(card, spec).left_out;
        let next = spec
            .actions
            .iter()
            .enumerate()
            .flat_map(|(n, action)| [left_out[n], self.states[action.card].cool])
            .filter(|&at| at > now)
            .min_by(f64::total_cmp);
        if let Some(at) = next {
            self.retry_at(card, at);
        }
    }

    /// Look at `card` again at `at`, unless it will be by then: a value that
    /// changes every frame would pile timers up.
    fn retry_at(&mut self, card: usize, at: f64) {
        let is_set = self.timers.iter().any(|std::cmp::Reverse(timer)| {
            timer.card == card && timer.due == Due::Retry && timer.at <= at
        });
        if !is_set {
            self.timer(at - self.now, card, Due::Retry);
        }
    }

    /// Stop what runs under `card` and plan again.
    fn replan(&mut self, card: usize, cause: Replan, host: &mut dyn Host) {
        let Some(spec) = self.spec(card) else {
            return;
        };
        self.note(card, Did::Replanned { cause });
        for action in &spec.actions {
            self.halt(action.card, host);
        }
        self.plan_anew(card, host);
    }

    /// The step's action was refused at its start.
    pub(super) fn step_refused(&mut self, card: usize, host: &mut dyn Host) {
        if self.states[card].active {
            self.replan(card, Replan::Refused, host);
        }
    }

    /// The step's action ended.
    pub(super) fn step_ended(&mut self, card: usize, action: usize, ok: bool, host: &mut dyn Host) {
        let Some(spec) = self.spec(card) else {
            return;
        };
        if !self.states[card].active {
            return;
        }
        let Some(n) = self.plan_of(card).map(|plan| plan.way[plan.at] as usize) else {
            return;
        };
        if spec.actions[n].card != action {
            return;
        }
        if !ok {
            self.leave_out(card, &spec, n);
            self.replan(card, Replan::Failed, host);
            return;
        }
        let mut waits: Option<f64> = None;
        for effect in &spec.actions[n].effects {
            match effect.made {
                Made::Written => {
                    if let Change::To(value) = &effect.change {
                        if effect.until_plan_ends {
                            self.memo(card, &spec).scoped.push(effect.slot);
                        }
                        self.set(effect.slot, value.clone());
                    }
                }
                Made::Expected => {
                    if !self.is_brought(effect.slot, &effect.change) {
                        let longest = waits.unwrap_or(0.0).max(effect.within);
                        waits = Some(longest);
                    }
                }
                Made::Hoped => {}
            }
        }
        let now = self.now;
        match waits {
            Some(seconds) => {
                if let Some(plan) = &mut self.memo(card, &spec).plan {
                    plan.waits = Some(now + seconds);
                }
                self.timer(seconds, card, Due::Expected);
            }
            None => self.next_step(card, &spec, host),
        }
    }

    fn leave_out(&mut self, card: usize, spec: &PlanSpec, n: usize) {
        let until = self.now + LEFT_OUT;
        self.memo(card, spec).left_out[n] = until;
        self.note(spec.actions[n].card, Did::LeftOut);
    }

    fn is_brought(&self, slot: usize, change: &Change) -> bool {
        match change {
            Change::To(Value::None) => !self.memory[slot].is_set(),
            Change::To(value) => {
                Test::compare(crate::document::Is::Equal, &self.memory[slot], value)
            }
            Change::Fill => self.memory[slot].is_set(),
        }
    }

    /// On to the step after the one that is done.
    fn next_step(&mut self, card: usize, spec: &PlanSpec, host: &mut dyn Host) {
        let Some(plan) = self.plan_of(card).cloned() else {
            return;
        };
        let goal = &spec.goals[plan.goal];
        let state = spec.state(&self.memory);
        // Reached, or no longer wanted: the next goal.
        if goal.wants & !state == 0 || !spec.applies(plan.goal, &self.memory) {
            self.plan_anew(card, host);
            return;
        }
        let n = plan.way[plan.at] as usize;
        let mut at = plan.at + 1;
        if at == plan.way.len() {
            // What was only hoped for is tried again for as long as it can be.
            let is_hoped = spec.actions[n]
                .effects
                .iter()
                .any(|effect| effect.made == Made::Hoped);
            let left_out = self.memo(card, spec).left_out[n] > self.now;
            // A try that took no time counts as a search, or one that never
            // reaches its goal would be taken without end.
            let now = self.now;
            if is_hoped && plan.began == now && !self.memo(card, spec).may_search(now) {
                self.leave_out(card, spec, n);
                self.replan(card, Replan::NotReached, host);
                return;
            }
            if !is_hoped || left_out || !spec.search[n].can_run(state) {
                self.replan(card, Replan::NotReached, host);
                return;
            }
            at = plan.at;
        }
        let next = spec.actions[plan.way[at] as usize].card;
        let now = self.now;
        if let Some(plan) = &mut self.memo(card, spec).plan {
            (plan.at, plan.waits, plan.began) = (at, None, now);
        }
        self.work.push(Work::Start(next));
    }

    /// Something a running Plan card reads has changed.
    pub(super) fn plan_looks(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.spec(card) else {
            return;
        };
        let Some(plan) = self.plan_of(card).cloned() else {
            return;
        };
        let n = plan.way[plan.at] as usize;
        if plan.waits.is_some() {
            if self.has_brought(&spec, n) {
                self.next_step(card, &spec, host);
            }
            return;
        }
        let current = spec.priority(plan.goal, &self.memory);
        if let Chosen::Plan(goal, way) = self.choose(card, &spec, current, host) {
            self.note(
                card,
                Did::Replanned {
                    cause: Replan::Higher,
                },
            );
            for action in &spec.actions {
                self.halt(action.card, host);
            }
            self.memo(card, &spec).plan = None;
            self.put_back(card);
            self.begin_plan(card, &spec, goal, way);
            return;
        }
        let goal = &spec.goals[plan.goal];
        let state = spec.state(&self.memory);
        // A goal that holds or no longer applies lets the step finish.
        if goal.wants & !state == 0 || !spec.applies(plan.goal, &self.memory) {
            return;
        }
        let step = spec.search[n];
        let reaches = step.can_run(state)
            && plan::still_reaches(
                &spec.search,
                &plan.way[plan.at + 1..],
                goal.wants,
                step.apply(state),
            );
        // A step that only hopes is one of several tries.
        let hopes = spec.actions[n]
            .effects
            .iter()
            .any(|effect| effect.made == Made::Hoped);
        if !(reaches || hopes && step.can_run(state)) {
            self.replan(card, Replan::Changed, host);
        }
    }

    /// What a step was expected to bring about has had its time.
    pub(super) fn expected_by_now(&mut self, card: usize, host: &mut dyn Host) {
        let Some(spec) = self.spec(card) else {
            return;
        };
        let Some(plan) = self.plan_of(card) else {
            return;
        };
        if !self.states[card].active || plan.waits.is_none_or(|until| until > self.now) {
            return;
        }
        let n = plan.way[plan.at] as usize;
        // It may have come in the very update its time ran out.
        if self.has_brought(&spec, n) {
            self.next_step(card, &spec, host);
            return;
        }
        self.leave_out(card, &spec, n);
        self.replan(card, Replan::NotBrought, host);
    }

    /// Whether all that action `n` is expected to bring about is there.
    fn has_brought(&self, spec: &PlanSpec, n: usize) -> bool {
        spec.actions[n]
            .effects
            .iter()
            .filter(|effect| effect.made == Made::Expected)
            .all(|effect| self.is_brought(effect.slot, &effect.change))
    }

    /// Whether a goal of the Plan card `card` could be begun now.
    pub(super) fn can_plan(&mut self, card: usize, host: &mut dyn Host) -> bool {
        let Some(spec) = self.spec(card) else {
            return false;
        };
        match self.choose(card, &spec, f64::NEG_INFINITY, host) {
            Chosen::Plan(..) => true,
            Chosen::NoWay => {
                self.wake_when_usable(card, &spec);
                false
            }
            Chosen::TooOften => {
                // Nothing may change again, so it is asked once more by itself.
                self.retry_at(card, self.now + 1.0);
                false
            }
            Chosen::Nothing => false,
        }
    }

    /// A Plan card no longer runs.
    pub(super) fn plan_left(&mut self, card: usize) {
        if let Some(memo) = self.memos.get_mut(&card) {
            memo.plan = None;
            self.put_back(card);
            self.states[card].held = false;
        }
    }
}
