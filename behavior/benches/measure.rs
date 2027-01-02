//! What planning costs: a search at its limit, and a thousand NPCs that all
//! plan again at once. Measurements:
//!
//! ```text
//! cargo bench -p npcs_behavior --bench measure
//! ```

mod alloc_count;

use std::sync::Arc;
use std::time::{Duration, Instant};

use alloc_count::allocated;
use npcs_behavior::document::Behavior;
use npcs_behavior::plan::{Action, Planner, STATES};
use npcs_behavior::runner::{Begun, Given, Host, RunId, Runner, Task};
use npcs_behavior::tree::{self, GraphRef, Value, What};

/// What the issue asks of one search.
const TARGET: Duration = Duration::from_micros(100);
/// The fact every action needs and the one nothing makes.
const HERE: u64 = 1 << 63;
const NEVER: u64 = 1 << 62;
const GOAL: u64 = (1 << 32) - 1;

struct Case {
    name: &'static str,
    actions: Vec<Action>,
    costs: Vec<u32>,
}

/// 32 actions over 64 facts whose goal is never reached, so that the search
/// goes on to its limit.
fn cases() -> Vec<Case> {
    let adds_one = |n: u32| Action {
        needs: HERE,
        adds: 1 << n,
        removes: 0,
    };
    // One action would give the whole goal and can never be taken. It makes
    // the guess of what is left worth nothing, so the search goes wide and
    // every state it looks into has all its successors made.
    let never = Action {
        needs: NEVER,
        adds: GOAL,
        removes: 0,
    };
    let wide = |each: &dyn Fn(u32) -> Action| -> Vec<Action> {
        (0..31).map(each).chain([never]).collect()
    };
    vec![
        Case {
            name: "deep",
            actions: (0..32).map(adds_one).collect(),
            costs: vec![1; 32],
        },
        Case {
            name: "wide",
            actions: wide(&adds_one),
            costs: vec![1; 32],
        },
        Case {
            name: "wide, order matters",
            actions: wide(&|n| Action {
                removes: 1 << ((n + 1) % 31),
                ..adds_one(n)
            }),
            costs: vec![1; 32],
        },
        Case {
            name: "wide, uneven costs",
            actions: wide(&adds_one),
            costs: (0..32).map(|n| 1 + (n * 7) % 5).collect(),
        },
    ]
}

/// Median, 99th of a hundred and most.
fn spread(mut all: Vec<Duration>) -> [Duration; 3] {
    all.sort();
    [
        all[all.len() / 2],
        all[all.len() * 99 / 100],
        all[all.len() - 1],
    ]
}

fn a_search_at_its_limit() {
    println!("limit {STATES} states, target {TARGET:?} a search");
    for case in cases() {
        let search =
            |planner: &mut Planner| planner.plan(&case.actions, GOAL, HERE, u32::MAX, &case.costs);
        let mut planner = Planner::default();
        let (out, cold, cold_bytes) = allocated(|| search(&mut planner));
        assert!(out.is_err(), "{}: {out:?}", case.name);
        let (_, warm, warm_bytes) = allocated(|| search(&mut planner));
        let took = (0..10_000)
            .map(|_| {
                let started = Instant::now();
                let out = std::hint::black_box(search(&mut planner));
                let took = started.elapsed();
                assert!(out.is_err());
                took
            })
            .collect();
        let [median, most_of, most] = spread(took);
        println!(
            "{}: {} states, {out:?}\n  time: median {median:?}, p99 {most_of:?}, most {most:?} \
             ({})\n  allocations: first search {cold} ({cold_bytes} bytes), \
             each after it {warm} ({warm_bytes} bytes)",
            case.name,
            planner.expanded,
            if most_of <= TARGET {
                "p99 within the target"
            } else {
                "p99 OVER the target"
            },
        );
    }
}

/// Every task keeps running.
struct Busy;

impl Host for Busy {
    fn start(&mut self, _: RunId, _: Task<'_>, _: &Given) -> Begun {
        Begun::Running
    }

    fn stop(&mut self, _: RunId) {}

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        true
    }

    fn distance(&self, _: &Value) -> Option<f64> {
        Some(10.0)
    }
}

fn a_thousand_plan_again_at_once() {
    let text = include_str!("../../assets/behaviors/ArmedGuard.behavior");
    let behavior = Behavior::load(text).unwrap();
    let (tree, problems) = tree::build("ArmedGuard", &behavior, &|_| None);
    let tree = Arc::new(tree.unwrap_or_else(|| panic!("{problems:?}")));
    let plan = (0..tree.cards.len())
        .find(|&card| matches!(tree.cards[card].what, What::Plan(_)))
        .unwrap();
    let mut npcs: Vec<Runner> = (0..1000).map(|n| Runner::new(tree.clone(), n)).collect();
    let [target, weapon, armed] = ["Target", "Weapon", "Armed"].map(|n| npcs[0].slot(n).unwrap());
    for npc in &mut npcs {
        npc.set(target, Value::Object(1));
        npc.set(weapon, Value::Object(2));
        npc.update(0.0, &mut Busy);
        assert!(npc.plan_of(plan).is_some());
    }
    let (mut took, mut times, mut bytes) = (Vec::new(), 0, 0);
    for round in 0..200 {
        // Given a weapon or robbed of it: the plan no longer fits either way.
        let has = Value::YesNo(round % 2 == 0);
        let started = Instant::now();
        let ((), once, much) = allocated(|| {
            for npc in &mut npcs {
                npc.set(armed, has.clone());
                // Not so often that an NPC is told to rest from searching.
                npc.update(0.3, &mut Busy);
            }
        });
        took.push(started.elapsed());
        (times, bytes) = (times + once, bytes + much);
        assert!(npcs.iter().all(|npc| npc.plan_of(plan).is_some()));
    }
    let [median, most_of, most] = spread(took);
    println!(
        "1000 NPCs planning again in one update, on one core: median {median:?}, p99 {most_of:?}, \
         most {most:?}; {:.1} allocations ({:.0} bytes) a replan\n\
         NPCs decide in 3/16 of *Time for NPCs*: 1.5 ms of the default 8 ms",
        times as f64 / 200_000.0,
        bytes as f64 / 200_000.0,
    );
}

fn main() {
    // `cargo bench` passes `--bench`; `cargo test --all-targets` runs this too, without it.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    a_search_at_its_limit();
    a_thousand_plan_again_at_once();
}
