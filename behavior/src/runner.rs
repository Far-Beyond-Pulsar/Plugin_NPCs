//! One NPC running a behavior.
//!
//! Nothing happens between events: [`Runner::update`] does work only when a
//! task ended, a value changed or a time has come ([`Runner::is_due`]). A tree
//! that never waits is held to [`STEPS`] a frame and goes on in the next.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::Arc;

use crate::document::Is;
use crate::htn;
use crate::plan::{NoPlan, Planner};
use crate::tree::{Card, GraphRef, Inputs, Source, Test, Tree, Value, What, fit};

mod debug;
mod network;
mod planning;
mod scoring;
mod steps;
pub use network::NetworkPlan;
use planning::Memo;
pub use planning::{Plan, Replan};
pub use steps::{LEFT_OUT, SEARCHES};

/// Cards one NPC may start or end in one update.
pub const STEPS: usize = 256;
/// Seconds between asking a condition graph that is being watched.
const ASK_AGAIN: f64 = 0.25;
/// Decisions kept while someone watches.
const KEPT: usize = 512;

/// One run of a task, by which the game says how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RunId(pub u64);

/// A task the game is asked to do.
#[derive(Clone, Debug)]
pub enum Task<'a> {
    /// By its kind (`crate::kinds`).
    Built(&'a str),
    Graph(&'a GraphRef),
}

/// Values for a task's fields or parameters, by id.
pub type Given = Vec<(String, Value)>;

pub enum Begun {
    /// [`Runner::finish`] will say how it ended.
    Running,
    Done(bool),
}

/// The game, as a tree sees it.
pub trait Host {
    fn start(&mut self, run: RunId, task: Task<'_>, given: &Given) -> Begun;
    /// The tree went elsewhere before the task ended.
    fn stop(&mut self, run: RunId);
    /// Ask a condition graph.
    fn ask(&mut self, graph: &GraphRef, given: &Given) -> bool;
    /// Run one search for a plan, for a host that measures them.
    fn search(&mut self, search: &mut dyn FnMut()) {
        search();
    }
    /// The search just run was a Plan card's and looked into `states` states.
    fn planned(&mut self, _states: usize) {}
    /// A Plan card gives up the plan it carries out for another.
    fn replanned(&mut self) {}
    /// Metres from the NPC to an object or a position; nothing for another
    /// value, or where nobody can tell.
    fn distance(&self, _to: &Value) -> Option<f64> {
        None
    }
}

/// Something that happened, for whoever watches.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub at: f64,
    /// The card's or the value's number.
    pub about: usize,
    pub what: Did,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Start,
    End {
        ok: bool,
    },
    /// It could not run: this condition did not hold, or it is cooling down.
    Skip {
        condition: Option<usize>,
    },
    /// A condition of its own no longer holds.
    Stop,
    /// The branch of this card took over.
    MadeWay {
        to: usize,
    },
    TimeUp,
    /// A memory value changed.
    Set,
    /// More steps than a frame allows: the tree never waits.
    TooBusy,
    /// A Plan card made a plan for a goal.
    Planned {
        goal: usize,
        steps: usize,
    },
    /// It found none for a goal.
    NoPlan {
        goal: usize,
        why: NoPlan,
    },
    /// It made its plan anew.
    Replanned {
        cause: Replan,
    },
    /// A Task Network made a plan.
    Decomposed {
        steps: usize,
    },
    /// It found none.
    NoWay {
        why: htn::NoPlan,
    },
    /// An action is planned without for a while.
    LeftOut,
    /// It is held before this card, at a breakpoint or a step.
    Paused,
}

#[derive(Clone, Debug, Default)]
struct State {
    active: bool,
    /// Counts starts and ends: a timer set for another run is stale.
    turn: u32,
    /// The branch being run, or how many have ended under a Together.
    child: usize,
    failed: bool,
    done: u32,
    cool: f64,
    /// Whether its conditions held when last looked at.
    held: bool,
    run: Option<RunId>,
    sides: Vec<Option<RunId>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    Waited,
    TimeUp,
    Cooled,
    Side(usize),
    Ask,
    /// What a step was expected to bring about has had its time.
    Expected,
    /// An action that was left out or resting is back.
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Timer {
    at: f64,
    card: usize,
    turn: u32,
    due: Due,
}

impl Eq for Timer {}

impl PartialOrd for Timer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Timer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.at
            .total_cmp(&other.at)
            .then(self.card.cmp(&other.card))
    }
}

#[derive(Clone, Copy, Debug)]
enum Work {
    Start(usize),
    End(usize, bool),
    /// The action of a Plan card ended: the card, the action, how.
    Stepped(usize, usize, bool),
    /// The action of a Plan card could not begin.
    Refused(usize, usize),
}

pub struct Runner {
    tree: Arc<Tree>,
    memory: Vec<Value>,
    states: Vec<State>,
    timers: BinaryHeap<Reverse<Timer>>,
    changed: Vec<usize>,
    finished: Vec<(RunId, bool)>,
    /// The last is next.
    work: Vec<Work>,
    now: f64,
    runs: u64,
    random: u64,
    log: Option<VecDeque<Decision>>,
    /// Decisions ever kept.
    noted: u64,
    /// Said once: it never waits.
    busy: bool,
    /// What each Plan card is about.
    memos: BTreeMap<usize, Memo>,
    /// What each Task Network card is about.
    networks: BTreeMap<usize, network::Memo>,
    planner: Planner,
    debug: debug::Debug,
}

impl Runner {
    /// `seed` makes its random choices its own.
    pub fn new(tree: Arc<Tree>, seed: u64) -> Self {
        Self {
            memory: tree
                .memory
                .iter()
                .map(|slot| slot.default.clone())
                .collect(),
            states: tree
                .cards
                .iter()
                .map(|card| State {
                    sides: vec![None; card.meanwhile.len()],
                    ..State::default()
                })
                .collect(),
            tree,
            timers: BinaryHeap::new(),
            changed: Vec::new(),
            finished: Vec::new(),
            work: Vec::new(),
            now: 0.0,
            runs: 0,
            random: seed ^ 0x9e37_79b9_7f4a_7c15,
            log: None,
            noted: 0,
            busy: false,
            memos: BTreeMap::new(),
            networks: BTreeMap::new(),
            planner: Planner::default(),
            debug: Default::default(),
        }
    }

    pub fn tree(&self) -> &Arc<Tree> {
        &self.tree
    }

    pub fn memory(&self) -> &[Value] {
        &self.memory
    }

    /// Seconds it has run.
    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn is_active(&self, card: usize) -> bool {
        self.states[card].active
    }

    /// The number of a value of the behavior's own memory, by name.
    pub fn slot(&self, name: &str) -> Option<usize> {
        self.tree.memory[..self.tree.own]
            .iter()
            .position(|slot| slot.name.eq_ignore_ascii_case(name))
    }

    /// Change a memory value; the tree looks at it in the next update.
    pub fn set(&mut self, slot: usize, value: Value) {
        if self.memory[slot] == value {
            return;
        }
        self.memory[slot] = value;
        self.note(slot, Did::Set);
        if !self.changed.contains(&slot) {
            self.changed.push(slot);
        }
    }

    /// A task the game was asked to do has ended.
    pub fn finish(&mut self, run: RunId, ok: bool) {
        self.finished.push((run, ok));
    }

    /// Keep decisions, or stop keeping them.
    pub fn watch(&mut self, on: bool) {
        if on != self.log.is_some() {
            self.log = on.then(VecDeque::new);
        }
    }

    pub fn decisions(&self) -> impl Iterator<Item = &Decision> {
        self.log.iter().flatten()
    }

    fn note(&mut self, about: usize, what: Did) {
        let at = self.now;
        if let Some(log) = &mut self.log {
            if log.len() == KEPT {
                log.pop_front();
            }
            log.push_back(Decision { at, about, what });
            self.noted += 1;
        }
    }

    /// How many decisions it has kept, those since forgotten included.
    pub fn noted(&self) -> u64 {
        self.noted
    }

    /// Those kept after the first `noted`.
    pub fn decisions_after(&self, noted: u64) -> impl Iterator<Item = &Decision> {
        // A runner begun anew counts from nothing again.
        let new = self.noted.checked_sub(noted).unwrap_or(self.noted);
        let kept = self.decisions().count();
        let skip = kept.saturating_sub(usize::try_from(new).unwrap_or(usize::MAX));
        self.decisions().skip(skip)
    }

    /// Whether it did more than a frame allows, since this was last asked.
    pub fn is_too_busy(&mut self) -> bool {
        std::mem::take(&mut self.busy)
    }

    /// Stop everything: the NPC is gone, or switched off.
    pub fn stop(&mut self, host: &mut dyn Host) {
        if !self.tree.cards.is_empty() {
            self.halt(0, host);
        }
        self.forget_held();
        self.work.clear();
        self.timers.clear();
    }

    /// Whether [`update`](Self::update) has anything to do once `seconds` have
    /// passed. If not, it may as well be told of them later.
    pub fn is_due(&self, seconds: f64) -> bool {
        let Some(top) = self.states.first() else {
            return false;
        };
        if self.held().is_some() {
            return false;
        }
        let timer = self.timers.peek();
        !top.active
            || !self.changed.is_empty()
            || !self.finished.is_empty()
            || !self.work.is_empty()
            || timer.is_some_and(|Reverse(timer)| timer.at <= self.now + seconds)
    }

    /// Go on for `seconds`.
    pub fn update(&mut self, seconds: f64, host: &mut dyn Host) {
        // Held, its time stands still too.
        if self.held().is_some() {
            return;
        }
        self.now += seconds;
        if self.tree.cards.is_empty() {
            return;
        }
        for (run, ok) in std::mem::take(&mut self.finished) {
            self.ended(run, ok);
        }
        let mut steps = 0;
        self.settle(&mut steps, host);
        for _ in 0..2 {
            // Not begun, or the whole tree ended: from the top.
            if !self.states[0].active && self.work.is_empty() && steps < STEPS {
                self.work.push(Work::Start(0));
                self.settle(&mut steps, host);
            }
            while let Some(&Reverse(timer)) = self.timers.peek() {
                if timer.at > self.now || steps >= STEPS || self.held().is_some() {
                    break;
                }
                self.timers.pop();
                self.time_has_come(timer, host);
                self.settle(&mut steps, host);
            }
        }
        if steps >= STEPS && !self.busy {
            self.busy = true;
            self.note(0, Did::TooBusy);
        }
    }

    fn ended(&mut self, run: RunId, ok: bool) {
        for (card, state) in self.states.iter_mut().enumerate() {
            if state.run == Some(run) {
                state.run = None;
                self.work.push(Work::End(card, ok));
                return;
            }
            if let Some(side) = state.sides.iter_mut().find(|side| **side == Some(run)) {
                *side = None;
                return;
            }
        }
    }

    /// Do what there is to do, and what that leads to.
    fn settle(&mut self, steps: &mut usize, host: &mut dyn Host) {
        loop {
            if self.held().is_some() {
                return;
            }
            while let Some(slot) = self.changed.pop() {
                let tree = self.tree.clone();
                for &card in &tree.watched[slot] {
                    self.look(card, host);
                }
            }
            if *steps >= STEPS {
                return;
            }
            let Some(work) = self.work.pop() else { return };
            *steps += 1;
            match work {
                Work::Start(card) => self.start(card, host),
                Work::End(card, ok) => self.end(card, ok, host),
                Work::Stepped(plan, action, ok) if self.is_network(plan) => {
                    self.network_step_ended(plan, action, ok, host);
                }
                Work::Stepped(plan, action, ok) => self.step_ended(plan, action, ok, host),
                Work::Refused(plan, _) if self.is_network(plan) => {
                    self.network_step_refused(plan, host);
                }
                Work::Refused(plan, _) => self.step_refused(plan, host),
            }
        }
    }

    fn timer(&mut self, seconds: f64, card: usize, due: Due) {
        let turn = self.states[card].turn;
        self.timers.push(Reverse(Timer {
            at: self.now + seconds.max(0.0),
            card,
            turn,
            due,
        }));
    }

    fn time_has_come(&mut self, timer: Timer, host: &mut dyn Host) {
        let card = timer.card;
        if timer.due == Due::Cooled || timer.due == Due::Retry {
            self.look(card, host);
            return;
        }
        // Asked about for as long as the cards beside it run, itself or not.
        if timer.due == Due::Ask {
            let runs = |card: usize| self.states[card].active;
            if runs(card) || self.tree.cards[card].parent.is_some_and(runs) {
                self.look(card, host);
                self.timer(ASK_AGAIN, card, Due::Ask);
            } else {
                self.states[card].turn += 1;
            }
            return;
        }
        if !self.states[card].active || self.states[card].turn != timer.turn {
            return;
        }
        match timer.due {
            Due::Waited => self.work.push(Work::End(card, true)),
            Due::TimeUp => {
                self.note(card, Did::TimeUp);
                self.halt(card, host);
                self.answer(card, self.tree.cards[card].limits.ignore_failure);
            }
            Due::Side(index) => {
                let tree = self.tree.clone();
                let (graph, params, every) = &tree.cards[card].meanwhile[index];
                if self.states[card].sides[index].is_none() {
                    let run = self.next_run();
                    self.states[card].sides[index] = Some(run);
                    if let Begun::Done(_) = host.start(run, Task::Graph(graph), &self.given(params))
                    {
                        self.states[card].sides[index] = None;
                    }
                }
                self.timer(*every, card, Due::Side(index));
            }
            Due::Expected if self.is_network(card) => self.network_expected_by_now(card, host),
            Due::Expected => self.expected_by_now(card, host),
            Due::Cooled | Due::Ask | Due::Retry => {}
        }
    }

    fn next_run(&mut self) -> RunId {
        self.runs += 1;
        RunId(self.runs)
    }

    fn value(&self, from: &Source) -> Value {
        match from {
            Source::Slot(slot) => self.memory[*slot].clone(),
            Source::Fixed(value) => value.clone(),
        }
    }

    fn given(&self, inputs: &Inputs) -> Given {
        inputs
            .iter()
            .map(|(id, from)| (id.clone(), self.value(from)))
            .collect()
    }

    fn number(&self, card: &Card, field: &str) -> f64 {
        card.inputs
            .iter()
            .find(|(id, _)| id == field)
            .and_then(|(_, from)| self.value(from).number())
            .unwrap_or_default()
    }

    /// From 0 to 1 (splitmix64).
    fn random(&mut self) -> f64 {
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.random;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// The first condition of `card` that does not hold.
    fn refused(&self, card: usize, host: &mut dyn Host) -> Option<usize> {
        self.tree.cards[card]
            .tests
            .iter()
            .position(|(test, _)| match test {
                Test::Compare { slot, is, than } => {
                    let than = if matches!(is, Is::Set | Is::NotSet) {
                        Value::None
                    } else {
                        self.value(than)
                    };
                    !Test::compare(*is, &self.memory[*slot], &than)
                }
                Test::Graph { graph, params } => !host.ask(graph, &self.given(params)),
            })
    }

    /// Its rest after the last time is over.
    pub fn is_cool(&self, card: usize) -> bool {
        self.states[card].cool <= self.now
    }

    /// Something a card's conditions watch has changed.
    fn look(&mut self, card: usize, host: &mut dyn Host) {
        let tree = self.tree.clone();
        let this = &tree.cards[card];
        let refused = self.refused(card, host);
        let plan = match &this.what {
            What::Plan(plan) => Some(plan.takes_over),
            What::Network { takes_over, .. } => Some(*takes_over),
            _ => None,
        };
        if self.states[card].active {
            if refused.is_some_and(|test| this.tests[test].1.stops()) {
                self.note(card, Did::Stop);
                self.states[card].held = false;
                self.halt(card, host);
                self.skipped(card);
            } else if matches!(this.what, What::Network { .. }) {
                self.network_looks(card, host);
            } else if plan.is_some() {
                self.plan_looks(card, host);
            } else if matches!(this.what, What::BestScore { .. }) {
                self.rescore(card, host);
            }
            return;
        }
        // Only a branch of a running Selector has anyone to take over from,
        // and only for one of those is a plan worth searching for.
        let under = this.parent.is_some_and(|parent| {
            matches!(tree.cards[parent].what, What::Selector) && self.states[parent].active
        });
        let holds = refused.is_none()
            && self.is_cool(card)
            && (plan != Some(true)
                || under
                    && if self.is_network(card) {
                        self.can_decompose(card, host)
                    } else {
                        self.can_plan(card, host)
                    });
        let held = std::mem::replace(&mut self.states[card].held, holds);
        let takes_over = this
            .tests
            .iter()
            .any(|(_, on_change)| on_change.takes_over());
        if !holds || held || !(takes_over || plan == Some(true)) {
            return;
        }
        let Some(parent) = this
            .parent
            .filter(|&parent| matches!(tree.cards[parent].what, What::Selector))
        else {
            return;
        };
        let branches = &tree.cards[parent].children;
        let Some(mine) = branches.iter().position(|&branch| branch == card) else {
            return;
        };
        let running = self.states[parent].child;
        if !self.states[parent].active || running <= mine || running >= branches.len() {
            return;
        }
        let branch = branches[running];
        self.note(branch, Did::MadeWay { to: card });
        self.halt(branch, host);
        // It may just have ended, and the Selector with it.
        self.work
            .retain(|work| !matches!(work, Work::End(ended, _) if *ended == parent));
        self.states[parent].child = mine;
        self.work.push(Work::Start(card));
    }

    /// Stop `card` and what is under it, without an answer to its parent.
    fn halt(&mut self, card: usize, host: &mut dyn Host) {
        let branch = card..self.tree.cards[card].end;
        for index in branch.clone().rev() {
            if self.states[index].active {
                self.leave(index, host);
            }
        }
        if self.work.is_empty() {
            return;
        }
        self.work.retain(|work| match work {
            Work::Start(card) | Work::End(card, _) => !branch.contains(card),
            Work::Stepped(_, card, _) | Work::Refused(_, card) => !branch.contains(card),
        });
    }

    /// Answer for a card that may not run. A step that may fail may be
    /// skipped too; a branch that cannot run is no answer for a Selector.
    fn skipped(&mut self, card: usize) {
        let this = &self.tree.cards[card];
        if let Some(plan) = this.parent.filter(|&parent| {
            matches!(
                self.tree.cards[parent].what,
                What::Plan(_) | What::Network { .. }
            )
        }) {
            self.work.push(Work::Refused(plan, card));
            return;
        }
        let in_sequence = this
            .parent
            .is_some_and(|parent| matches!(self.tree.cards[parent].what, What::Sequence));
        self.answer(card, this.limits.ignore_failure && in_sequence);
    }

    /// A card no longer runs: its task, what ran meanwhile, its timers.
    fn leave(&mut self, card: usize, host: &mut dyn Host) {
        let cooldown = self.tree.cards[card].limits.cooldown;
        let state = &mut self.states[card];
        state.active = false;
        state.turn += 1;
        for run in state
            .run
            .take()
            .into_iter()
            .chain(state.sides.iter_mut().filter_map(Option::take))
        {
            host.stop(run);
        }
        if matches!(self.tree.cards[card].what, What::Plan(_)) {
            self.plan_left(card);
        }
        if self.is_network(card) {
            self.network_left(card);
        }
        if let Some(seconds) = cooldown.filter(|&seconds| seconds > 0.0) {
            self.states[card].cool = self.now + seconds;
            self.states[card].held = false;
            self.timer(seconds, card, Due::Cooled);
        }
    }

    fn start(&mut self, card: usize, host: &mut dyn Host) {
        self.states[card].done = 0;
        let tree = self.tree.clone();
        let this = &tree.cards[card];
        let refused = self.refused(card, host);
        let cool = self.is_cool(card);
        self.states[card].held = refused.is_none() && cool;
        if this.tests.iter().any(|(test, on_change)| {
            matches!(test, Test::Graph { .. }) && (on_change.stops() || on_change.takes_over())
        }) && !self
            .timers
            .iter()
            .any(|Reverse(timer)| timer.card == card && timer.due == Due::Ask)
        {
            self.timer(ASK_AGAIN, card, Due::Ask);
        }
        if refused.is_some() || !cool {
            self.note(card, Did::Skip { condition: refused });
            self.skipped(card);
            return;
        }
        if self.holds_at(card) {
            return;
        }
        if let Some(seconds) = this.limits.time_limit {
            self.timer(seconds, card, Due::TimeUp);
        }
        for index in 0..this.meanwhile.len() {
            self.timer(0.0, card, Due::Side(index));
        }
        self.run(card, host);
    }

    /// Start what a card does, for the first time or again.
    fn run(&mut self, card: usize, host: &mut dyn Host) {
        self.note(card, Did::Start);
        let tree = self.tree.clone();
        let this = &tree.cards[card];
        let state = &mut self.states[card];
        (state.active, state.child, state.failed) = (true, 0, false);
        match &this.what {
            What::Selector | What::Sequence => match this.children.first() {
                Some(&first) => self.work.push(Work::Start(first)),
                None => self.work.push(Work::End(card, false)),
            },
            What::Plan(_) => self.plan_anew(card, host),
            What::Network { .. } => self.decompose_anew(card, host),
            What::BestScore { .. } => self.run_best(card, host),
            What::Together { .. } => {
                if this.children.is_empty() {
                    self.work.push(Work::End(card, false));
                }
                self.work
                    .extend(this.children.iter().rev().map(|&child| Work::Start(child)));
            }
            What::PickOne { weights } => {
                // Only among those that can run now.
                let can: Vec<f64> = this
                    .children
                    .iter()
                    .zip(weights)
                    .map(|(&child, &weight)| {
                        if self.is_cool(child) && self.refused(child, host).is_none() {
                            weight
                        } else {
                            0.0
                        }
                    })
                    .collect();
                let mut left = self.random() * can.iter().sum::<f64>();
                let picked = can.iter().position(|&weight| {
                    left -= weight;
                    weight > 0.0 && left < 0.0
                });
                match picked.or_else(|| can.iter().rposition(|&weight| weight > 0.0)) {
                    Some(picked) => {
                        self.states[card].child = picked;
                        self.work.push(Work::Start(this.children[picked]));
                    }
                    None => self.work.push(Work::End(card, false)),
                }
            }
            What::Wait => {
                let vary = self.number(this, "vary") * (self.random() * 2.0 - 1.0);
                let seconds = self.number(this, "seconds") + vary;
                self.timer(seconds, card, Due::Waited);
            }
            What::SetValue { slot } => {
                let to = this
                    .inputs
                    .iter()
                    .find(|(id, _)| id == "to")
                    .map(|(_, from)| self.value(from));
                self.set(*slot, fit(to.unwrap_or_default(), &tree, *slot));
                self.work.push(Work::End(card, true));
            }
            What::Inner { memory, given } => {
                for slot in memory.clone() {
                    self.set(slot, tree.memory[slot].default.clone());
                }
                for (slot, from) in given {
                    self.set(*slot, self.value(from));
                }
                match this.children.first() {
                    Some(&child) => self.work.push(Work::Start(child)),
                    None => self.work.push(Work::End(card, false)),
                }
            }
            What::Task | What::Graph(_) => {
                let run = self.next_run();
                self.states[card].run = Some(run);
                let task = match &this.what {
                    What::Graph(graph) => Task::Graph(graph),
                    _ => Task::Built(&this.kind),
                };
                if let Begun::Done(ok) = host.start(run, task, &self.given(&this.inputs)) {
                    self.states[card].run = None;
                    self.work.push(Work::End(card, ok));
                }
            }
        }
    }

    /// What a card did has ended.
    fn end(&mut self, card: usize, ok: bool, host: &mut dyn Host) {
        if !self.states[card].active {
            return;
        }
        let tree = self.tree.clone();
        // The other branches of a Together end with the first.
        for &child in &tree.cards[card].children {
            self.halt(child, host);
        }
        let limits = &tree.cards[card].limits;
        let ok = (ok != limits.invert) || limits.ignore_failure;
        self.states[card].done += 1;
        // Once more, unless its time is up or it was told to stop.
        let again = limits
            .repeat
            .is_some_and(|times| times == 0 || self.states[card].done < times);
        if ok && again && self.refused(card, host).is_none() {
            self.note(card, Did::End { ok });
            self.run(card, host);
            return;
        }
        self.leave(card, host);
        self.note(card, Did::End { ok });
        self.answer(card, ok);
    }

    /// Tell a card's parent how it went.
    fn answer(&mut self, card: usize, ok: bool) {
        let tree = self.tree.clone();
        let Some(parent) = tree.cards[card]
            .parent
            .filter(|&parent| self.states[parent].active)
        else {
            return;
        };
        let branches = &tree.cards[parent].children;
        match tree.cards[parent].what {
            What::Plan(_) | What::Network { .. } => {
                self.work.push(Work::Stepped(parent, card, ok));
            }
            What::Selector | What::Sequence => {
                let selector = matches!(tree.cards[parent].what, What::Selector);
                let next = self.states[parent].child + 1;
                if ok == selector || next >= branches.len() {
                    self.work.push(Work::End(parent, ok));
                } else {
                    self.states[parent].child = next;
                    self.work.push(Work::Start(branches[next]));
                }
            }
            What::Together { first } => {
                self.states[parent].child += 1;
                self.states[parent].failed |= !ok;
                if first {
                    self.work.push(Work::End(parent, ok));
                } else if self.states[parent].child == branches.len() {
                    self.work
                        .push(Work::End(parent, !self.states[parent].failed));
                }
            }
            _ => self.work.push(Work::End(parent, ok)),
        }
    }
}
