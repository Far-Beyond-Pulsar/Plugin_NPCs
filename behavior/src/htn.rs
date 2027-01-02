//! The search of a Task Network: hierarchical task network planning, total
//! order, depth first.
//!
//! A network is Tasks, each with methods tried from the top, each a list of
//! steps and further Tasks. [`decompose`] takes the first Task apart into
//! steps whose needs hold one after the other, going back to the last choice
//! when nothing fits. As on a Plan card ([`plan`](crate::plan)) a **fact** is
//! a comparison, a bit of a `u64`; a **counter** is a whole number the steps
//! set and add to. A network is compiled by
//! [`tree::network`](crate::tree::network), so a Task here has its arguments
//! already: one with other arguments is another Task.
//!
//! The search knows nothing of memory or of the game.

use crate::document::Is;

/// Tasks one network may have, one for each set of arguments.
pub const TASKS: usize = 64;
/// Methods and step cards it may have, counted after copying.
pub const METHODS: usize = 64;
pub const STEP_CARDS: usize = 64;
/// Comparisons it may look at, and counters it may have.
pub const COMPARISONS: usize = 64;
pub const COUNTERS: usize = 8;
/// Steps a plan may have.
pub const STEPS: usize = 32;
/// How deep Tasks may be inside Tasks.
pub const DEPTH: usize = 16;
/// Methods one search may enter.
pub const ENTERED: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Step(u8),
    Task(u8),
}

/// A comparison of a counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Check {
    pub counter: u8,
    pub is: Is,
    /// Which of [`State::operands`] it is compared with.
    pub than: u8,
}

/// What has to hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub facts: u64,
    pub checks: Vec<Check>,
    /// A condition on a fixed argument that is false.
    pub never: bool,
}

/// What a step does to a counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// To one that is not set, as to 0.
    Add(i64),
    Set(Option<i64>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub needs: Needs,
    /// The facts that hold afterwards, and those that no longer do.
    pub adds: u64,
    pub removes: u64,
    pub counts: Vec<(u8, Op)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Method {
    pub needs: Needs,
    pub parts: Vec<Part>,
}

/// The first Task is where planning starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    /// The methods of each Task, from the top.
    pub tasks: Vec<Vec<u8>>,
    pub methods: Vec<Method>,
    pub steps: Vec<Step>,
}

/// What a plan changes as it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Sim {
    pub facts: u64,
    pub counters: [Option<i64>; COUNTERS],
}

/// What a search starts from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct State {
    pub sim: Sim,
    /// What counters are compared with, as the bits of an `f64`.
    pub operands: Vec<Option<u64>>,
}

/// The methods and steps that may be taken now, a bit for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Usable {
    pub methods: u64,
    pub steps: u64,
}

impl Default for Usable {
    fn default() -> Self {
        Self {
            methods: u64::MAX,
            steps: u64::MAX,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Way {
    pub steps: Vec<u8>,
    /// For each Task taken apart, in order, which of its methods was taken,
    /// from 0. Of two plans, the lower at the first difference has priority.
    pub record: Vec<u8>,
}

/// The methods of a plan, by where among its steps they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Laid {
    /// For each step, the methods it is inside of, the outermost first.
    pub around: Vec<Vec<u8>>,
    /// Each method with the number of steps before it.
    pub entered: Vec<(u8, usize)>,
}

/// Why there is no plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoPlan {
    /// Nothing fits.
    NoWay,
    /// More than [`ENTERED`] methods.
    TooMany,
    /// Only a plan of more than [`STEPS`] steps might do.
    TooLong,
    /// Only Tasks more than [`DEPTH`] deep might do.
    TooDeep,
}

/// What stopped a method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Left out, or its condition graph said no.
    Unusable,
    /// A condition on a fixed argument is false.
    Never,
    /// These facts do not hold.
    Facts(u64),
    Counter(Check),
    TooLong,
    TooDeep,
    /// A Task met inside itself in the same state.
    Itself,
    /// A Task without a method.
    NoMethod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    /// The step it stopped at; none for the method's own conditions, or a
    /// Task.
    pub step: Option<u8>,
    pub why: Why,
}

/// A method the search looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tried {
    pub task: u8,
    pub method: u8,
    pub depth: u8,
    /// What stopped it last; none for a method of the plan.
    pub stopped: Option<Stop>,
}

impl Network {
    fn lacks(&self, needs: &Needs, sim: &Sim, operands: &[Option<u64>]) -> Option<Why> {
        if needs.never {
            return Some(Why::Never);
        }
        let missing = needs.facts & !sim.facts;
        if missing != 0 {
            return Some(Why::Facts(missing));
        }
        needs
            .checks
            .iter()
            .find(|check| !check.holds(sim, operands))
            .map(|&check| Why::Counter(check))
    }

    /// Whether the method's own conditions hold.
    pub fn method_holds(&self, method: u8, sim: &Sim, operands: &[Option<u64>]) -> bool {
        let method = &self.methods[usize::from(method)];
        self.lacks(&method.needs, sim, operands).is_none()
    }

    /// Whether the step's needs hold.
    pub fn step_holds(&self, step: u8, sim: &Sim, operands: &[Option<u64>]) -> bool {
        let step = &self.steps[usize::from(step)];
        self.lacks(&step.needs, sim, operands).is_none()
    }

    /// Where the methods of a plan are, from its method record.
    pub fn laid(&self, record: &[u8]) -> Laid {
        let mut laid = Laid::default();
        let mut record = record.iter();
        if !self.tasks.is_empty() {
            self.lay(0, &mut record, &mut Vec::new(), &mut laid);
        }
        laid
    }

    /// The record lists the Tasks in the order the search took them apart:
    /// depth first, each before its parts.
    fn lay(
        &self,
        task: u8,
        record: &mut std::slice::Iter<'_, u8>,
        around: &mut Vec<u8>,
        laid: &mut Laid,
    ) {
        let Some(&number) = record.next() else {
            return;
        };
        let Some(&m) = self.tasks[usize::from(task)].get(usize::from(number)) else {
            return;
        };
        laid.entered.push((m, laid.around.len()));
        around.push(m);
        for &part in &self.methods[usize::from(m)].parts {
            match part {
                Part::Step(_) => laid.around.push(around.clone()),
                Part::Task(task) => self.lay(task, record, around, laid),
            }
        }
        around.pop();
    }

    /// Whether the steps can be taken one after the other from `state`, and
    /// what there is then.
    pub fn run_forward(&self, steps: &[u8], state: &State, usable: Usable) -> Option<Sim> {
        steps.iter().try_fold(state.sim, |sim, &n| {
            let step = &self.steps[usize::from(n)];
            let may = usable.steps & (1 << n) != 0
                && self.lacks(&step.needs, &sim, &state.operands).is_none();
            may.then(|| step.apply(sim))
        })
    }
}

impl Check {
    pub fn holds(&self, sim: &Sim, operands: &[Option<u64>]) -> bool {
        let value = sim.counters[usize::from(self.counter)].map(|n| n as f64);
        let than = operands
            .get(usize::from(self.than))
            .copied()
            .flatten()
            .map(f64::from_bits);
        let both = value.zip(than);
        match self.is {
            Is::Set => value.is_some(),
            Is::NotSet => value.is_none(),
            Is::Equal => value == than,
            Is::NotEqual => value != than,
            Is::More => both.is_some_and(|(value, than)| value > than),
            Is::Less => both.is_some_and(|(value, than)| value < than),
        }
    }
}

impl Step {
    pub fn apply(&self, mut sim: Sim) -> Sim {
        sim.facts = (sim.facts & !self.removes) | self.adds;
        for &(counter, op) in &self.counts {
            let value = &mut sim.counters[usize::from(counter)];
            *value = match op {
                Op::Add(by) => Some(value.unwrap_or(0).saturating_add(by)),
                Op::Set(to) => to,
            };
        }
        sim
    }
}

/// The plan of `network` with the highest priority from `state`. `trace`, when
/// given, gets every method looked at and what stopped it.
///
/// The same arguments give the same answer.
pub fn decompose(
    network: &Network,
    state: &State,
    usable: Usable,
    trace: Option<&mut Vec<Tried>>,
) -> Result<Way, NoPlan> {
    if network.tasks.is_empty() {
        return Err(NoPlan::NoWay);
    }
    let mut search = Search {
        network,
        operands: &state.operands,
        usable,
        trace,
        way: Way::default(),
        last: None,
        entered: 0,
        too_many: false,
        too_long: false,
        too_deep: false,
    };
    if search.task(0, None, None, state.sim) {
        return Ok(search.way);
    }
    Err(if search.too_many {
        NoPlan::TooMany
    } else if search.too_long {
        NoPlan::TooLong
    } else if search.too_deep {
        NoPlan::TooDeep
    } else {
        NoPlan::NoWay
    })
}

/// The Task being taken apart, and those it is inside of.
struct Frame<'a> {
    task: u8,
    sim: Sim,
    depth: usize,
    up: Option<&'a Frame<'a>>,
}

/// What is still to be done, the next first.
struct Rest<'a> {
    part: Part,
    inside: &'a Frame<'a>,
    next: Option<&'a Rest<'a>>,
}

struct Search<'n, 't> {
    network: &'n Network,
    operands: &'n [Option<u64>],
    usable: Usable,
    trace: Option<&'t mut Vec<Tried>>,
    way: Way,
    last: Option<Stop>,
    entered: usize,
    too_many: bool,
    too_long: bool,
    too_deep: bool,
}

impl Search<'_, '_> {
    fn stop(&mut self, step: Option<u8>, why: Why) -> bool {
        self.last = Some(Stop { step, why });
        false
    }

    /// Do all of `next` from `sim`.
    fn run<'a>(&mut self, next: Option<&'a Rest<'a>>, sim: Sim) -> bool {
        let Some(rest) = next else {
            return true;
        };
        let n = match rest.part {
            Part::Task(task) => return self.task(task, Some(rest.inside), rest.next, sim),
            Part::Step(n) => n,
        };
        let network = self.network;
        let step = &network.steps[usize::from(n)];
        if self.usable.steps & (1 << n) == 0 {
            return self.stop(Some(n), Why::Unusable);
        }
        if let Some(why) = network.lacks(&step.needs, &sim, self.operands) {
            return self.stop(Some(n), why);
        }
        if self.way.steps.len() == STEPS {
            self.too_long = true;
            return self.stop(Some(n), Why::TooLong);
        }
        self.way.steps.push(n);
        if self.run(rest.next, step.apply(sim)) {
            return true;
        }
        self.way.steps.pop();
        false
    }

    /// Put `parts` in front of `next`, and go on.
    fn enter<'a>(
        &mut self,
        parts: &[Part],
        inside: &'a Frame<'a>,
        next: Option<&'a Rest<'a>>,
        sim: Sim,
    ) -> bool {
        match parts.split_last() {
            None => self.run(next, sim),
            Some((&part, front)) => {
                let rest = Rest { part, inside, next };
                self.enter(front, inside, Some(&rest), sim)
            }
        }
    }

    fn task<'a>(
        &mut self,
        task: u8,
        up: Option<&'a Frame<'a>>,
        next: Option<&'a Rest<'a>>,
        sim: Sim,
    ) -> bool {
        let depth = up.map_or(0, |frame| frame.depth) + 1;
        if depth > DEPTH {
            self.too_deep = true;
            return self.stop(None, Why::TooDeep);
        }
        let mut above = up;
        while let Some(frame) = above {
            if frame.task == task && frame.sim == sim {
                return self.stop(None, Why::Itself);
            }
            above = frame.up;
        }
        let frame = Frame {
            task,
            sim,
            depth,
            up,
        };
        let network = self.network;
        if network.tasks[usize::from(task)].is_empty() {
            return self.stop(None, Why::NoMethod);
        }
        for (number, &m) in network.tasks[usize::from(task)].iter().enumerate() {
            if self.too_many {
                return false;
            }
            let method = &network.methods[usize::from(m)];
            let lacks = if self.usable.methods & (1 << m) == 0 {
                Some(Why::Unusable)
            } else {
                network.lacks(&method.needs, &sim, self.operands)
            };
            if lacks.is_none() {
                if self.entered == ENTERED {
                    self.too_many = true;
                    return false;
                }
                self.entered += 1;
            }
            let entry = self.trace.as_mut().map(|trace| {
                trace.push(Tried {
                    task,
                    method: m,
                    depth: depth as u8,
                    stopped: None,
                });
                trace.len() - 1
            });
            match lacks {
                Some(why) => {
                    self.stop(None, why);
                }
                None => {
                    self.way.record.push(number as u8);
                    if self.enter(&method.parts, &frame, next, sim) {
                        return true;
                    }
                    self.way.record.pop();
                }
            }
            if let (Some(trace), Some(entry)) = (self.trace.as_mut(), entry) {
                trace[entry].stopped = self.last;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    /// Four Tasks, each referring only to later ones, so none is met inside
    /// itself and the limits are never reached.
    fn random_network(seed: &mut u64) -> Network {
        let bits = |seed: &mut u64, count: u64| {
            (0..count).fold(0u64, |all, _| all | 1 << (random(seed) % 5))
        };
        let needs = |seed: &mut u64| {
            let facts = if random(seed).is_multiple_of(2) {
                0
            } else {
                bits(seed, 1)
            };
            let checks = if random(seed).is_multiple_of(4) {
                vec![Check {
                    counter: 0,
                    is: if random(seed).is_multiple_of(2) {
                        Is::More
                    } else {
                        Is::Less
                    },
                    than: 0,
                }]
            } else {
                Vec::new()
            };
            Needs {
                facts,
                checks,
                never: false,
            }
        };
        let mut network = Network::default();
        for _ in 0..6 {
            let adds = bits(seed, 1);
            let counts = if random(seed).is_multiple_of(3) {
                vec![(0, Op::Add(random(seed) as i64 % 3 - 1))]
            } else {
                Vec::new()
            };
            let step = Step {
                needs: needs(seed),
                adds,
                removes: bits(seed, 1) & !adds,
                counts,
            };
            network.steps.push(step);
        }
        const TASKS: u64 = 4;
        for task in 0..TASKS {
            let mut methods = Vec::new();
            for _ in 0..1 + random(seed) % 3 {
                let parts = (0..random(seed) % 3)
                    .map(|_| {
                        if task + 1 < TASKS && random(seed).is_multiple_of(3) {
                            let later = task + 1 + random(seed) % (TASKS - task - 1);
                            Part::Task(later as u8)
                        } else {
                            Part::Step((random(seed) % 6) as u8)
                        }
                    })
                    .collect();
                methods.push(network.methods.len() as u8);
                let method = Method {
                    needs: needs(seed),
                    parts,
                };
                network.methods.push(method);
            }
            network.tasks.push(methods);
        }
        network
    }

    #[derive(Clone, Copy)]
    enum Did {
        Method(u8),
        Step(u8),
    }

    /// Every way to take `parts` apart, whether or not it holds: what was
    /// entered and taken, in order, and the method record.
    fn every(network: &Network, parts: &[Part]) -> Vec<(Vec<Did>, Vec<u8>)> {
        let Some((&first, rest)) = parts.split_first() else {
            return vec![(Vec::new(), Vec::new())];
        };
        let heads = match first {
            Part::Step(n) => vec![(vec![Did::Step(n)], Vec::new())],
            Part::Task(task) => network.tasks[usize::from(task)]
                .iter()
                .enumerate()
                .flat_map(|(number, &m)| {
                    every(network, &network.methods[usize::from(m)].parts)
                        .into_iter()
                        .map(move |(did, record)| {
                            let mut all = vec![Did::Method(m)];
                            all.extend(did);
                            let mut numbers = vec![number as u8];
                            numbers.extend(record);
                            (all, numbers)
                        })
                })
                .collect(),
        };
        let tails = every(network, rest);
        heads
            .iter()
            .flat_map(|(did, record)| {
                tails.iter().map(move |(more, numbers)| {
                    (
                        [did.as_slice(), more].concat(),
                        [record.as_slice(), numbers].concat(),
                    )
                })
            })
            .collect()
    }

    /// The plan with the lowest record of all that hold, by trying them all.
    fn slow(network: &Network, state: &State) -> Option<Way> {
        let holds = |did: &[Did]| {
            let mut sim = state.sim;
            let mut steps = Vec::new();
            for &did in did {
                match did {
                    Did::Method(m) => {
                        let needs = &network.methods[usize::from(m)].needs;
                        if network.lacks(needs, &sim, &state.operands).is_some() {
                            return None;
                        }
                    }
                    Did::Step(n) => {
                        let step = &network.steps[usize::from(n)];
                        if network.lacks(&step.needs, &sim, &state.operands).is_some() {
                            return None;
                        }
                        sim = step.apply(sim);
                        steps.push(n);
                    }
                }
            }
            Some(steps)
        };
        every(network, &[Part::Task(0)])
            .into_iter()
            .filter_map(|(did, record)| holds(&did).map(|steps| Way { steps, record }))
            .min_by(|a, b| a.record.cmp(&b.record))
    }

    #[test]
    fn it_finds_what_trying_everything_finds() {
        let mut seed = 7;
        let mut found = 0;
        for _ in 0..3000 {
            let network = random_network(&mut seed);
            let mut counters = [None; COUNTERS];
            counters[0] = Some((random(&mut seed) % 3) as i64);
            let state = State {
                sim: Sim {
                    facts: random(&mut seed) % 32,
                    counters,
                },
                operands: vec![Some(1.0f64.to_bits())],
            };
            let out = decompose(&network, &state, Usable::default(), None);
            let best = slow(&network, &state);
            match out {
                Ok(way) => {
                    found += 1;
                    let ran = network.run_forward(&way.steps, &state, Usable::default());
                    assert!(ran.is_some(), "{way:?} {network:?}");
                    assert_eq!(Some(way), best, "{network:?} {state:?}");
                }
                Err(NoPlan::TooMany) => {}
                Err(why) => assert_eq!(best, None, "{why:?}: {network:?} {state:?}"),
            }
        }
        assert!(found > 500, "only {found} had a plan");
    }

    /// One Task that is `parts` when `facts` hold.
    fn method(facts: u64, parts: Vec<Part>) -> Method {
        Method {
            needs: Needs {
                facts,
                ..Needs::default()
            },
            parts,
        }
    }

    #[test]
    fn a_task_inside_itself_in_the_same_state_goes_back() {
        let network = Network {
            tasks: vec![vec![0, 1]],
            methods: vec![method(0, vec![Part::Task(0)]), method(0, Vec::new())],
            steps: Vec::new(),
        };
        let out = decompose(&network, &State::default(), Usable::default(), None);
        assert_eq!(
            out,
            Ok(Way {
                steps: Vec::new(),
                record: vec![1],
            })
        );
    }

    #[test]
    fn the_limits_are_named() {
        let step = Step::default();
        let long = Network {
            tasks: vec![vec![0]],
            methods: vec![method(0, vec![Part::Step(0); STEPS + 1])],
            steps: vec![step.clone()],
        };
        let out = decompose(&long, &State::default(), Usable::default(), None);
        assert_eq!(out, Err(NoPlan::TooLong));

        let deep = Network {
            tasks: (0..=DEPTH as u8).map(|n| vec![n]).collect(),
            methods: (0..=DEPTH as u8)
                .map(|n| {
                    let next = (usize::from(n) < DEPTH).then_some(Part::Task(n + 1));
                    method(0, next.into_iter().collect())
                })
                .collect(),
            steps: vec![step],
        };
        let out = decompose(&deep, &State::default(), Usable::default(), None);
        assert_eq!(out, Err(NoPlan::TooDeep));
    }

    /// Nine Tasks in a row, each with two methods, and then a step that can
    /// never be taken: the search looks until its limit.
    fn hard() -> Network {
        const TASKS: u8 = 9;
        let mut network = Network {
            tasks: vec![vec![0]],
            methods: vec![method(0, Vec::new())],
            steps: vec![
                Step::default(),
                Step {
                    needs: Needs {
                        facts: 1,
                        ..Needs::default()
                    },
                    ..Step::default()
                },
            ],
        };
        network.methods[0].parts = (1..=TASKS).map(Part::Task).chain([Part::Step(1)]).collect();
        for _ in 0..TASKS {
            let first = network.methods.len() as u8;
            network.methods.push(method(0, vec![Part::Step(0)]));
            network.methods.push(method(0, vec![Part::Step(0)]));
            network.tasks.push(vec![first, first + 1]);
        }
        network
    }

    #[test]
    fn a_search_enters_no_more_than_its_limit() {
        let mut trace = Vec::new();
        let out = decompose(
            &hard(),
            &State::default(),
            Usable::default(),
            Some(&mut trace),
        );
        assert_eq!(out, Err(NoPlan::TooMany));
        assert_eq!(trace.len(), ENTERED);
    }

    /// The gate: at most 100 µs, median.
    /// `cargo test --release -p npcs_behavior htn::tests::a_hard_search -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn a_hard_search() {
        let network = hard();
        let state = State::default();
        let mut took: Vec<_> = (0..1000)
            .map(|_| {
                let started = std::time::Instant::now();
                let out = decompose(&network, &state, Usable::default(), None);
                let took = started.elapsed();
                assert_eq!(out, Err(NoPlan::TooMany));
                took
            })
            .collect();
        took.sort();
        println!(
            "median {:?}, most {:?}",
            took[took.len() / 2],
            took[took.len() - 1]
        );
    }
}
