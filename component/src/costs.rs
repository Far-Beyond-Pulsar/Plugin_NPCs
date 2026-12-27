//! What deciding costs, by behavior and by NPC, and how long NPCs waited for
//! their turn when the time for it was used up. Over the last second of the
//! game's clock. Walking, ways and looking are shared work and not told apart.

use std::collections::HashMap;
use std::time::Duration;

use pulsar_scenedb::Entity;

/// Seconds the figures are taken over.
const WINDOW: f64 = 1.0;
/// Behaviors listed, the dearest first.
const LISTED: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally {
    time: Duration,
    decided: u32,
    /// Seconds waited: in all, and the longest.
    waited: f64,
    longest: f64,
}

impl Tally {
    fn add(&mut self, time: Duration, waited: f64) {
        self.time += time;
        self.decided += 1;
        self.waited += waited;
        self.longest = self.longest.max(waited);
    }

    /// In words, over `frames` frames that had `budget` each to decide in.
    fn line(&self, name: &str, frames: u32, budget: Duration) -> String {
        let a_frame = self.time.as_secs_f64() / f64::from(frames.max(1));
        let share = a_frame / budget.as_secs_f64().max(1e-9) * 100.0;
        format!(
            "{name}: {:.3} ms a frame ({share:.0}% of the time to decide), decided {} times, \
             waited {:.0} ms on average and {:.0} ms at most",
            a_frame * 1000.0,
            self.decided,
            self.waited / f64::from(self.decided.max(1)) * 1000.0,
            self.longest * 1000.0,
        )
    }
}

#[derive(Default)]
struct Window {
    frames: u32,
    behaviors: HashMap<String, Tally>,
    npcs: HashMap<Entity, Tally>,
}

#[derive(Default)]
pub struct Costs {
    since: f64,
    now: Window,
    /// The last whole window.
    last: Window,
    /// Since when each that waits for its turn does, and the last frame it
    /// was seen to.
    waiting: HashMap<Entity, (f64, u64)>,
}

impl Costs {
    /// A frame at `clock` begins.
    pub fn frame(&mut self, clock: f64, frame: u64) {
        // The clock starts again when the level does.
        if clock < self.since || clock - self.since >= WINDOW {
            self.since = clock;
            self.last = std::mem::take(&mut self.now);
            self.waiting.retain(|_, (_, seen)| *seen + 1 >= frame);
        }
        self.now.frames += 1;
    }

    /// `instance` has something to decide and no time was left for it.
    pub fn waits(&mut self, instance: Entity, clock: f64, frame: u64) {
        let known = self.waiting.entry(instance).or_insert((clock, frame));
        known.1 = frame;
    }

    /// `instance`, which runs `behavior`, decided at `clock` and took `time`.
    pub fn decided(&mut self, instance: Entity, behavior: &str, clock: f64, time: Duration) {
        let since = self.waiting.remove(&instance);
        let waited = since.map_or(0.0, |(since, _)| (clock - since).max(0.0));
        match self.now.behaviors.get_mut(behavior) {
            Some(tally) => tally.add(time, waited),
            None => {
                let tally = self.now.behaviors.entry(behavior.to_owned()).or_default();
                tally.add(time, waited);
            }
        }
        self.now.npcs.entry(instance).or_default().add(time, waited);
    }

    /// What the last second cost, a line each: the NPC `instance`, then the
    /// behaviors, the dearest first. `budget` is a frame's time to decide.
    pub fn lines(&self, instance: Entity, budget: Duration) -> Vec<String> {
        let frames = self.last.frames;
        let mut lines = Vec::new();
        if let Some(own) = self.last.npcs.get(&instance) {
            lines.push(own.line("This NPC", frames, budget));
        }
        let mut behaviors: Vec<_> = self.last.behaviors.iter().collect();
        behaviors.sort_by(|a, b| b.1.time.cmp(&a.1.time).then_with(|| a.0.cmp(b.0)));
        let listed = behaviors.iter().take(LISTED);
        lines.extend(listed.map(|(name, tally)| tally.line(name, frames, budget)));
        if !self.waiting.is_empty() {
            lines.push(format!(
                "{} NPCs are waiting for their turn",
                self.waiting.len()
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn the_dearest_behavior_comes_first_and_waiting_is_counted() {
        let (first, second) = (Entity::from_bits(1), Entity::from_bits(2));
        let mut costs = Costs::default();
        costs.frame(0.0, 1);
        costs.decided(first, "cheap.behavior", 0.0, MS);
        costs.waits(second, 0.0, 1);
        costs.frame(0.5, 2);
        costs.waits(second, 0.5, 2);
        costs.decided(second, "dear.behavior", 0.5, MS * 3);
        // Nothing is told before a window is whole.
        assert!(costs.lines(first, MS).is_empty());
        costs.frame(1.0, 3);
        let lines = costs.lines(second, MS * 2);
        assert!(
            lines[0].starts_with("This NPC: 1.500 ms a frame (75%"),
            "{lines:?}"
        );
        assert!(lines[1].starts_with("dear.behavior"), "{lines:?}");
        assert!(lines[1].contains("waited 500 ms"), "{lines:?}");
        assert!(lines[2].starts_with("cheap.behavior"), "{lines:?}");
        assert_eq!(lines.len(), 3);
    }
}
