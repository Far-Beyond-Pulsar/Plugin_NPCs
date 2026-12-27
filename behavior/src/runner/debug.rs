//! Holding one NPC at a card: a breakpoint stops it before the card starts,
//! and nothing of it goes on until it is told to.

use std::collections::BTreeSet;

use super::{Did, Runner, Work};

#[derive(Default)]
pub(super) struct Debug {
    /// Cards to hold before.
    breaks: BTreeSet<usize>,
    /// The card it is held before.
    held: Option<usize>,
    /// The card that was held, which starts without being held again.
    pass: Option<usize>,
    /// Hold before the next card that starts.
    step: bool,
}

impl Runner {
    /// Hold before these cards start, in place of those given before.
    pub fn set_breakpoints(&mut self, cards: BTreeSet<usize>) {
        self.debug.breaks = cards;
    }

    /// The card it is held before.
    pub fn held(&self) -> Option<usize> {
        self.debug.held
    }

    /// Go on to the next breakpoint.
    pub fn resume(&mut self) {
        self.debug.step = false;
        if let Some(card) = self.debug.held.take() {
            self.debug.pass = Some(card);
        }
    }

    /// Start the card it is held before, and hold before the one that starts
    /// next. Without a card held, hold before the next that starts.
    pub fn step(&mut self) {
        self.resume();
        self.debug.step = true;
    }

    /// Forget the breakpoints and go on: nobody is watching.
    pub fn release(&mut self) {
        self.debug.breaks.clear();
        self.resume();
    }

    /// Whether `card`, about to start, is held instead.
    pub(super) fn holds_at(&mut self, card: usize) -> bool {
        if self.debug.pass == Some(card) {
            self.debug.pass = None;
            return false;
        }
        if !self.debug.step && !self.debug.breaks.contains(&card) {
            return false;
        }
        self.debug.step = false;
        self.debug.held = Some(card);
        self.work.push(Work::Start(card));
        self.note(card, Did::Paused);
        true
    }

    pub(super) fn forget_held(&mut self) {
        self.debug.held = None;
        self.debug.pass = None;
    }
}
