//! What running the steps of a plan takes, for a Plan card and for a Task
//! Network: what a step's end writes and waits for, which steps are left out,
//! and how often an NPC may search.

use super::{Did, Due, Runner, Test, Value, Work};
use crate::document::{Is, Made};
use crate::tree::{Change, EffectSpec};

/// Seconds an action that failed is planned without.
pub const LEFT_OUT: f64 = 5.0;
/// Searches one NPC may make for a card in a second.
pub const SEARCHES: usize = 4;
/// Seconds a card rests that had to search more often than that.
const RESTS: f64 = 5.0;
/// Steps one card may have to leave out: those of a Task Network are the most.
const LEFT: usize = crate::htn::STEP_CARDS;

/// What is kept of a planning card's steps from one run of it to the next.
#[derive(Clone, Debug)]
pub(super) struct Book {
    /// Until when each step is planned without.
    pub left_out: [f64; LEFT],
    searched: [f64; SEARCHES],
    /// Values written for as long as the plan lasts.
    pub scoped: Vec<usize>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            left_out: [0.0; LEFT],
            searched: [f64::NEG_INFINITY; SEARCHES],
            scoped: Vec::new(),
        }
    }
}

impl Book {
    /// Note a search at `now`; false when there have been too many.
    pub fn may_search(&mut self, now: f64) -> bool {
        let oldest = &mut self.searched[0];
        if now - *oldest < 1.0 {
            return false;
        }
        *oldest = now;
        self.searched.rotate_left(1);
        true
    }
}

impl Runner {
    /// End a card that had to search too often, and let it rest.
    pub(super) fn rest_from_searching(&mut self, card: usize) {
        self.note(card, Did::TooBusy);
        self.states[card].cool = self.now + RESTS;
        self.states[card].held = false;
        self.timer(RESTS, card, Due::Cooled);
        self.work.push(Work::End(card, false));
    }

    /// Look at `card` again at `at`, unless it will be by then: a value that
    /// changes every frame would pile timers up.
    pub(super) fn retry_at(&mut self, card: usize, at: f64) {
        let is_set = self.timers.iter().any(|std::cmp::Reverse(timer)| {
            timer.card == card && timer.due == Due::Retry && timer.at <= at
        });
        if !is_set {
            self.timer(at - self.now, card, Due::Retry);
        }
    }

    /// Set values that were written for a plan back to their defaults.
    pub(super) fn set_back(&mut self, slots: Vec<usize>) {
        for slot in slots {
            let default = self.tree.memory[slot].default.clone();
            self.set(slot, default);
        }
    }

    /// Whether `change` of `slot` is there.
    pub(super) fn is_brought(&self, slot: usize, change: &Change) -> bool {
        match change {
            Change::To(Value::None) => !self.memory[slot].is_set(),
            Change::To(value) => Test::compare(Is::Equal, &self.memory[slot], value),
            Change::Fill => self.memory[slot].is_set(),
        }
    }

    /// Whether all that is expected of `effects` is there.
    pub(super) fn all_brought(&self, effects: &[EffectSpec]) -> bool {
        effects
            .iter()
            .filter(|effect| effect.made == Made::Expected)
            .all(|effect| self.is_brought(effect.slot, &effect.change))
    }

    /// Write what the planner writes of `effects` when a step succeeds. Gives
    /// the seconds what is expected and not yet there has to come.
    pub(super) fn write_effects(
        &mut self,
        effects: &[EffectSpec],
        scoped: &mut Vec<usize>,
    ) -> Option<f64> {
        let mut waits: Option<f64> = None;
        for effect in effects {
            match effect.made {
                Made::Written => {
                    if let Change::To(value) = &effect.change {
                        if effect.until_plan_ends {
                            scoped.push(effect.slot);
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
        waits
    }
}
