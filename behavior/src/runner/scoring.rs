//! A Best Score card: the child worth most runs, and another takes over only
//! when it is worth clearly more.

use super::{Did, Host, Runner, Value, What, Work};
use crate::score;

impl Runner {
    /// What the card `card` is worth now; 0 with no score.
    pub fn score_of(&self, card: usize) -> f64 {
        let Some((from, curve)) = &self.tree.cards[card].score else {
            return 0.0;
        };
        // Yes and no are 1 and 0; anything else is 1 when it is set.
        let value = match self.value(from) {
            Value::YesNo(yes) => f64::from(u8::from(yes)),
            other => other
                .number()
                .unwrap_or_else(|| f64::from(u8::from(other.is_set()))),
        };
        score::at(curve, value)
    }

    /// The branch of `card` worth most among those that can run now, the
    /// first of equals.
    fn best(&mut self, card: usize, host: &mut dyn Host) -> Option<(usize, f64)> {
        let tree = self.tree.clone();
        let mut best: Option<(usize, f64)> = None;
        for (n, &child) in tree.cards[card].children.iter().enumerate() {
            if !self.is_cool(child) || self.refused(child, host).is_some() {
                continue;
            }
            let score = self.score_of(child);
            if best.is_none_or(|(_, most)| score > most) {
                best = Some((n, score));
            }
        }
        best
    }

    pub(super) fn run_best(&mut self, card: usize, host: &mut dyn Host) {
        match self.best(card, host) {
            Some((n, _)) => {
                self.states[card].child = n;
                self.work
                    .push(Work::Start(self.tree.cards[card].children[n]));
            }
            None => self.work.push(Work::End(card, false)),
        }
    }

    /// Something a running Best Score card reads has changed.
    pub(super) fn rescore(&mut self, card: usize, host: &mut dyn Host) {
        let What::BestScore { margin } = &self.tree.cards[card].what else {
            return;
        };
        let margin = self.value(margin).number().unwrap_or_default().max(0.0);
        let Some(&running) = self.tree.cards[card].children.get(self.states[card].child) else {
            return;
        };
        let waits = |work: &Work| matches!(work, Work::Start(next) if *next == running);
        // One that has ended answers for the card.
        if !self.states[running].active && !self.work.iter().any(waits) {
            return;
        }
        let Some((n, score)) = self.best(card, host) else {
            return;
        };
        let next = self.tree.cards[card].children[n];
        if next == running || score <= self.score_of(running) + margin {
            return;
        }
        self.note(running, Did::MadeWay { to: next });
        self.halt(running, host);
        self.work.retain(|work| !waits(work));
        self.states[card].child = n;
        self.work.push(Work::Start(next));
    }
}
