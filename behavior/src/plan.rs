//! The search of a Plan card: which actions, in which order, make a goal true.
//!
//! A **fact** is a comparison a goal wants or an action needs, numbered by
//! [`tree`](crate::tree) when a behavior is laid out. A state is the set of
//! facts known to hold, as bits. Only what holds is ever asked for, so a fact
//! that is false and one that nobody can tell are the same here.
//!
//! The search is A* from the state there is, forward. It knows nothing of
//! memory or of the game: the game, *Try it* and the tests call the same
//! function.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// Facts, actions and goals one Plan card may have.
pub const FACTS: usize = 64;
pub const ACTIONS: usize = 32;
pub const GOALS: usize = 16;
/// Steps a plan may have.
pub const STEPS: usize = 8;
/// States one search may look into.
pub const STATES: usize = 350;

/// What the search knows of one action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Action {
    /// The facts that have to hold.
    pub needs: u64,
    /// Those that hold afterwards.
    pub adds: u64,
    /// Those that no longer do.
    pub removes: u64,
}

impl Action {
    pub fn can_run(&self, state: u64) -> bool {
        self.needs & !state == 0
    }

    pub fn apply(&self, state: u64) -> u64 {
        (state & !self.removes) | self.adds
    }
}

/// Why there is no plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoPlan {
    /// These facts do not hold, and no action that could help makes them.
    Missing(u64),
    /// Every order was tried.
    NoOrder,
    /// More than [`STATES`] states.
    TooWide,
    /// Only a plan of more than [`STEPS`] steps would do.
    TooLong,
}

/// Which actions reach `goal` from `state` most cheaply, in order; none when
/// it holds already.
///
/// `usable` has a bit for each action that may be taken now, and `costs` what
/// each costs now, 1 or more. The same arguments give the same plan.
pub fn plan(
    actions: &[Action],
    goal: u64,
    state: u64,
    usable: u32,
    costs: &[u32],
) -> Result<Vec<u8>, NoPlan> {
    Planner::default().plan(actions, goal, state, usable, costs)
}

struct Node {
    state: u64,
    cost: u32,
    steps: u8,
    action: u8,
    from: u32,
}

/// The room a search works in, to be used again.
#[derive(Default)]
pub struct Planner {
    nodes: Vec<Node>,
    /// The cheapest known way to each state: its cost and steps.
    seen: HashMap<u64, (u32, u8)>,
    /// By what it costs at least, then what is left, then when it was found.
    open: BinaryHeap<Reverse<(u32, u32, u32)>>,
    relevant: Vec<u8>,
    /// States the last search looked into.
    pub expanded: usize,
}

impl Planner {
    pub fn plan(
        &mut self,
        actions: &[Action],
        goal: u64,
        state: u64,
        usable: u32,
        costs: &[u32],
    ) -> Result<Vec<u8>, NoPlan> {
        self.expanded = 0;
        if goal & !state == 0 {
            return Ok(Vec::new());
        }
        self.keep_relevant(actions, goal, usable)?;
        let needed = (self.relevant.iter()).fold(goal, |all, &n| all | actions[n as usize].needs);
        let made = (self.relevant.iter()).fold(0, |all, &n| all | actions[n as usize].adds);
        let missing = needed & !state & !made;
        if goal & !state & !made != 0 {
            return Err(NoPlan::Missing(missing));
        }
        // What the goal is left at least: so many actions of the cheapest.
        let most = (self.relevant.iter())
            .map(|&n| (actions[n as usize].adds & goal).count_ones())
            .max()
            .unwrap_or(0)
            .max(1);
        let cheapest = (self.relevant.iter())
            .map(|&n| costs[n as usize])
            .min()
            .unwrap_or(1);
        let least = |state: u64| (goal & !state).count_ones().div_ceil(most) * cheapest;

        self.nodes.clear();
        self.seen.clear();
        self.open.clear();
        self.nodes.push(Node {
            state,
            cost: 0,
            steps: 0,
            action: 0,
            from: 0,
        });
        self.seen.insert(state, (0, 0));
        self.open.push(Reverse((least(state), 0, 0)));
        let mut cut = false;
        while let Some(Reverse((_, _, at))) = self.open.pop() {
            let Node {
                state, cost, steps, ..
            } = self.nodes[at as usize];
            if goal & !state == 0 {
                return Ok(self.way(at));
            }
            // A cheaper way there was found since.
            if self
                .seen
                .get(&state)
                .is_some_and(|&(known, _)| known < cost)
            {
                continue;
            }
            if self.expanded == STATES {
                return Err(NoPlan::TooWide);
            }
            self.expanded += 1;
            if usize::from(steps) == STEPS {
                cut = true;
                continue;
            }
            for &n in &self.relevant {
                let action = actions[n as usize];
                if !action.can_run(state) {
                    continue;
                }
                let next = action.apply(state);
                let total = cost.saturating_add(costs[n as usize]);
                let steps = steps + 1;
                if next == state
                    || self
                        .seen
                        .get(&next)
                        .is_some_and(|&(known, in_steps)| known <= total && in_steps <= steps)
                {
                    continue;
                }
                self.seen.insert(next, (total, steps));
                let index = self.nodes.len() as u32;
                self.nodes.push(Node {
                    state: next,
                    cost: total,
                    steps,
                    action: n,
                    from: at,
                });
                let left = least(next);
                self.open
                    .push(Reverse((total.saturating_add(left), left, index)));
            }
        }
        Err(if cut {
            NoPlan::TooLong
        } else if missing != 0 {
            NoPlan::Missing(missing)
        } else {
            NoPlan::NoOrder
        })
    }

    /// The actions that make something the goal wants, or something one of
    /// those needs, and so on.
    fn keep_relevant(&mut self, actions: &[Action], goal: u64, usable: u32) -> Result<(), NoPlan> {
        self.relevant.clear();
        let (mut wanted, mut kept) = (goal, 0u32);
        loop {
            let before = kept;
            for (n, action) in actions.iter().enumerate().take(ACTIONS) {
                if usable & (1 << n) != 0 && kept & (1 << n) == 0 && action.adds & wanted != 0 {
                    kept |= 1 << n;
                    wanted |= action.needs;
                }
            }
            if kept == before {
                break;
            }
        }
        // In the card's order, which decides between equals.
        self.relevant
            .extend((0..ACTIONS as u8).filter(|&n| kept & (1 << n) != 0));
        if self.relevant.is_empty() {
            return Err(NoPlan::Missing(goal));
        }
        Ok(())
    }

    fn way(&self, mut at: u32) -> Vec<u8> {
        let mut way = Vec::new();
        while at != 0 {
            let node = &self.nodes[at as usize];
            way.push(node.action);
            at = node.from;
        }
        way.reverse();
        way
    }
}

/// Whether the rest of a plan still reaches its goal from `state`.
pub fn still_reaches(actions: &[Action], rest: &[u8], goal: u64, mut state: u64) -> bool {
    for &n in rest {
        let action = actions[n as usize];
        if !action.can_run(state) {
            return false;
        }
        state = action.apply(state);
    }
    goal & !state == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARMED_NO: u64 = 1;
    const ARMED: u64 = 2;
    const AT_WEAPON: u64 = 4;
    const WEAPON: u64 = 8;
    const TARGET: u64 = 16;
    const NO_TARGET: u64 = 32;

    /// Go to the weapon, pick it up, attack.
    fn guard() -> [Action; 3] {
        [
            Action {
                needs: ARMED_NO | WEAPON,
                adds: AT_WEAPON,
                removes: 0,
            },
            Action {
                needs: AT_WEAPON,
                adds: ARMED,
                removes: ARMED_NO,
            },
            Action {
                needs: ARMED | TARGET,
                adds: NO_TARGET,
                removes: TARGET,
            },
        ]
    }

    #[test]
    fn a_guard_fetches_a_weapon_before_it_attacks() {
        let unarmed = ARMED_NO | WEAPON | TARGET;
        let plan_from = |state| plan(&guard(), NO_TARGET, state, u32::MAX, &[2, 1, 1]);
        assert_eq!(plan_from(unarmed), Ok(vec![0, 1, 2]));
        assert_eq!(plan_from(ARMED | TARGET), Ok(vec![2]));
        assert_eq!(plan_from(NO_TARGET), Ok(vec![]));
        for _ in 0..1000 {
            assert_eq!(plan_from(unarmed), Ok(vec![0, 1, 2]));
        }
    }

    #[test]
    fn it_says_what_is_missing() {
        // No weapon anywhere.
        let none = plan(&guard(), NO_TARGET, ARMED_NO | TARGET, u32::MAX, &[2, 1, 1]);
        assert_eq!(none, Err(NoPlan::Missing(WEAPON)));
        // Attacking is left out.
        let out = plan(&guard(), NO_TARGET, ARMED | TARGET, 0b011, &[2, 1, 1]);
        assert_eq!(out, Err(NoPlan::Missing(NO_TARGET)));
    }

    #[test]
    fn the_cheaper_way_wins_and_equals_go_by_order() {
        let way = |needs, adds| Action {
            needs,
            adds,
            removes: 0,
        };
        // Two steps of 1, or one of 3, or of 2.
        let actions = [way(1, 2), way(2, 4), way(1, 4), way(1, 4)];
        assert_eq!(
            plan(&actions, 4, 1, u32::MAX, &[1, 1, 3, 3]),
            Ok(vec![0, 1])
        );
        assert_eq!(plan(&actions, 4, 1, u32::MAX, &[1, 2, 2, 2]), Ok(vec![2]));
    }

    #[test]
    fn a_plan_may_not_be_too_long() {
        let chain: Vec<Action> = (0..STEPS + 1)
            .map(|n| Action {
                needs: 1 << n,
                adds: 1 << (n + 1),
                removes: 0,
            })
            .collect();
        let costs = vec![1; chain.len()];
        let long = plan(&chain, 1 << (STEPS + 1), 1, u32::MAX, &costs);
        assert_eq!(long, Err(NoPlan::TooLong));
        let fits = plan(&chain, 1 << STEPS, 1, u32::MAX, &costs);
        assert_eq!(fits.map(|way| way.len()), Ok(STEPS));
    }

    fn random(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    /// The least any order of up to `STEPS` actions costs, by trying them all.
    fn slow(actions: &[Action], goal: u64, state: u64, costs: &[u32], steps: usize) -> Option<u32> {
        if goal & !state == 0 {
            return Some(0);
        }
        if steps == 0 {
            return None;
        }
        (0..actions.len())
            .filter(|&n| actions[n].can_run(state) && actions[n].apply(state) != state)
            .filter_map(|n| {
                let rest = slow(actions, goal, actions[n].apply(state), costs, steps - 1)?;
                Some(rest + costs[n])
            })
            .min()
    }

    #[test]
    fn every_plan_reaches_its_goal_as_cheaply_as_any() {
        let mut seed = 11;
        let mut found = 0;
        for _ in 0..3000 {
            let mut bits =
                |count: u64| (0..count).fold(0u64, |all, _| all | 1 << (random(&mut seed) % 6));
            let actions: Vec<Action> = (0..5)
                .map(|_| {
                    let adds = bits(2);
                    Action {
                        needs: bits(1),
                        adds,
                        removes: bits(1) & !adds,
                    }
                })
                .collect();
            let (goal, state) = (bits(2), bits(2));
            let costs: Vec<u32> = (0..5).map(|_| 1 + (random(&mut seed) % 4) as u32).collect();
            let best = slow(&actions, goal, state, &costs, 6);
            match plan(&actions, goal, state, u32::MAX, &costs) {
                Ok(way) => {
                    found += 1;
                    assert!(still_reaches(&actions, &way, goal, state), "{way:?}");
                    let cost: u32 = way.iter().map(|&n| costs[n as usize]).sum();
                    if way.len() <= 6 {
                        assert_eq!(Some(cost), best, "{actions:?} {goal} {state}");
                    }
                }
                Err(why) => assert_eq!(best, None, "{why:?}: {actions:?} {goal} {state}"),
            }
        }
        assert!(found > 500, "only {found} had a plan");
    }

    /// `cargo test --release -p npcs_behavior plan::tests::a_hard_search -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn a_hard_search() {
        // 32 actions over 64 facts, each making one more of a goal that the
        // last of them can never complete: the search looks until its limit.
        let actions: Vec<Action> = (0..32)
            .map(|n| Action {
                needs: 1 << 63,
                adds: 1 << n,
                removes: 0,
            })
            .collect();
        let goal = (1u64 << 32) - 1;
        let costs = [1; 32];
        let mut planner = Planner::default();
        let mut took: Vec<_> = (0..1000)
            .map(|_| {
                let started = std::time::Instant::now();
                let out = planner.plan(&actions, goal, 1 << 63, u32::MAX, &costs);
                let took = started.elapsed();
                assert!(out.is_err() && planner.expanded > 0, "{out:?}");
                took
            })
            .collect();
        took.sort();
        println!(
            "{} states: median {:?}, most {:?}",
            planner.expanded,
            took[took.len() / 2],
            took[took.len() - 1]
        );
    }
}
