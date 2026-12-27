//! A recording of what NPCs decided, to go through after the game stopped.
//!
//! Whoever records asks the game ([`crate::watch::recorded`]) a few times a
//! second and [adds](Recording::add) what it hears. All of it is in the
//! recorder's memory and none on disk: at most [`LIMIT`] bytes of it, the
//! oldest forgotten first.

use std::collections::{HashMap, VecDeque};

use crate::watch::Thoughts;

/// Bytes a recording holds at most, roughly: the text of what was heard.
pub const LIMIT: usize = 16 * 1024 * 1024;
/// Decisions shown with a moment, those up to it.
const BEFORE: usize = 100;

/// What one NPC was like when it was heard from.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// With the decisions new since the frame before it of the same NPC.
    pub thoughts: Thoughts,
    pub npc: String,
    bytes: usize,
}

#[derive(Debug)]
pub struct Recording {
    frames: VecDeque<Frame>,
    bytes: usize,
    limit: usize,
    /// By NPC: its name, and how many decisions it had made.
    heard: HashMap<String, (String, u64)>,
}

impl Default for Recording {
    fn default() -> Self {
        Self::with_limit(LIMIT)
    }
}

fn size(thoughts: &Thoughts) -> usize {
    let memory = thoughts.memory.iter();
    let text = memory
        .map(|(a, b, c)| a.len() + b.len() + c.len() + 72)
        .chain(thoughts.decided.iter().map(|(_, said)| said.len() + 32))
        .chain(thoughts.cards.iter().map(|card| card.len() + 24))
        .chain(thoughts.plans.iter().map(|plan| plan.len() + 24))
        .chain(thoughts.planning.iter().map(|line| line.len() + 24));
    std::mem::size_of::<Frame>() + thoughts.doing.len() + text.sum::<usize>()
}

impl Recording {
    pub fn with_limit(limit: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            bytes: 0,
            limit,
            heard: HashMap::new(),
        }
    }

    /// The decisions heard of each NPC, to ask only for the later ones.
    pub fn heard(&self) -> impl Iterator<Item = (&str, u64)> {
        self.heard.iter().map(|(npc, (_, n))| (npc.as_str(), *n))
    }

    /// Keep what `npc` is like now, if anything about it is new.
    pub fn add(&mut self, npc: &str, name: &str, thoughts: Thoughts) {
        self.heard.insert(npc.into(), (name.into(), thoughts.noted));
        let last = self.frames.iter().rev().find(|frame| frame.npc == npc);
        let same = thoughts.decided.is_empty()
            && last.is_some_and(|frame| {
                let was = &frame.thoughts;
                (&was.cards, &was.memory, &was.plans, &was.problem)
                    == (
                        &thoughts.cards,
                        &thoughts.memory,
                        &thoughts.plans,
                        &thoughts.problem,
                    )
            });
        if same {
            return;
        }
        let bytes = size(&thoughts);
        self.bytes += bytes;
        self.frames.push_back(Frame {
            thoughts,
            npc: npc.into(),
            bytes,
        });
        while self.bytes > self.limit {
            let Some(gone) = self.frames.pop_front() else {
                break;
            };
            self.bytes -= gone.bytes;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The NPCs there are frames of, with their names, by name.
    pub fn npcs(&self) -> Vec<(String, String)> {
        let mut npcs: Vec<(String, String)> = self
            .heard
            .iter()
            .filter(|(npc, _)| self.frames.iter().any(|frame| frame.npc == **npc))
            .map(|(npc, (name, _))| (npc.clone(), name.clone()))
            .collect();
        npcs.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
        npcs
    }

    /// How many moments of `npc` there are.
    pub fn moments(&self, npc: &str) -> usize {
        self.frames.iter().filter(|frame| frame.npc == npc).count()
    }

    /// What `npc` was like at its moment `n`, from the oldest kept, with what
    /// it had decided up to then.
    pub fn at(&self, npc: &str, n: usize) -> Option<Thoughts> {
        let theirs = || self.frames.iter().filter(|frame| frame.npc == npc);
        let mut thoughts = theirs().nth(n)?.thoughts.clone();
        let mut decided: Vec<_> = theirs()
            .take(n + 1)
            .flat_map(|frame| frame.thoughts.decided.iter().cloned())
            .collect();
        decided.drain(..decided.len().saturating_sub(BEFORE));
        thoughts.decided = decided;
        // Nothing is held in the past.
        thoughts.held = None;
        Some(thoughts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thoughts(card: &str, noted: u64, decided: &[&str]) -> Thoughts {
        Thoughts {
            cards: vec![card.into()],
            noted,
            decided: decided.iter().map(|said| (0.0, (*said).into())).collect(),
            ..Thoughts::default()
        }
    }

    #[test]
    fn a_recording_is_gone_through_and_forgets_the_oldest() {
        let mut recording = Recording::default();
        recording.add("a", "Guard", thoughts("patrol", 1, &["Patrol began"]));
        recording.add("a", "Guard", thoughts("patrol", 1, &[]));
        recording.add("a", "Guard", thoughts("chase", 2, &["Chase began"]));
        assert_eq!(recording.moments("a"), 2, "nothing new is not kept");
        let first = recording.at("a", 0).unwrap();
        assert_eq!(first.cards, ["patrol"]);
        assert_eq!(recording.at("a", 1).unwrap().decided.len(), 2);

        let mut small = Recording::with_limit(1);
        small.add("a", "Guard", thoughts("patrol", 1, &["Patrol began"]));
        assert!(small.is_empty());
    }
}
