//! What a behavior without a Plan card costs. It uses only what was there
//! before the Plan card, so that the same file, with `alloc_count/`, runs on
//! the commit before it (`49680d7`) and the two can be compared:
//!
//! ```text
//! cargo bench -p npcs_behavior --bench measure_no_plan
//! ```

mod alloc_count;

use std::sync::Arc;
use std::time::Instant;

use alloc_count::allocated;
use npcs_behavior::document::Behavior;
use npcs_behavior::runner::{Begun, Given, Host, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef, Value};

/// The ready-made guard as it was before the Plan card and is still.
const GUARD: &str = include_str!("../../assets/behaviors/Guard.behavior");
const NPCS: usize = 1000;
const FRAMES: usize = 3600;

#[derive(Default)]
struct Game {
    running: Vec<RunId>,
}

impl Host for Game {
    fn start(&mut self, run: RunId, _: Task<'_>, _: &Given) -> Begun {
        self.running.push(run);
        Begun::Running
    }

    fn stop(&mut self, run: RunId) {
        self.running.retain(|&other| other != run);
    }

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        true
    }
}

fn a_behavior_without_a_plan() {
    let behavior = Behavior::load(GUARD).unwrap();
    let (tree, problems) = tree::build("Guard", &behavior, &|_| None);
    let tree = Arc::new(tree.unwrap_or_else(|| panic!("{problems:?}")));
    let (_, made, made_bytes) = allocated(|| Runner::new(tree.clone(), 0));
    let mut rounds = Vec::new();
    let (mut times, mut bytes) = (0, 0);
    for _ in 0..7 {
        let mut npcs: Vec<(Runner, Game)> = (0..NPCS)
            .map(|n| (Runner::new(tree.clone(), n as u64), Game::default()))
            .collect();
        let target = npcs[0].0.slot("Target").unwrap();
        let started = Instant::now();
        let ((), once, much) = allocated(|| {
            for frame in 0..FRAMES {
                for (n, (npc, game)) in npcs.iter_mut().enumerate() {
                    // Once a second each sees someone or loses them.
                    if (frame + n) % 60 == 0 {
                        let seen = ((frame + n) / 60) % 2 == 0;
                        let value = if seen { Value::Object(1) } else { Value::None };
                        npc.set(target, value);
                    }
                    // And twice a second what it does ends.
                    if (frame + n) % 30 == 0 {
                        for run in game.running.drain(..) {
                            npc.finish(run, true);
                        }
                    }
                    npc.update(1.0 / 60.0, game);
                }
            }
        });
        rounds.push(started.elapsed().as_nanos() as f64 / (NPCS * FRAMES) as f64);
        (times, bytes) = (once, much);
    }
    rounds.sort_by(f64::total_cmp);
    let updates = (NPCS * FRAMES) as f64;
    println!(
        "Guard without a Plan card: {:.1} ns an NPC and update (median of 7), {:.1} at best\n\
         {:.4} allocations ({:.2} bytes) an NPC and update\n\
         a new NPC: {made} allocations ({made_bytes} bytes), {} bytes itself",
        rounds[3],
        rounds[0],
        times as f64 / updates,
        bytes as f64 / updates,
        std::mem::size_of::<Runner>(),
    );
}

fn main() {
    // `cargo bench` passes `--bench`; `cargo test --all-targets` runs this too, without it.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    a_behavior_without_a_plan();
}
