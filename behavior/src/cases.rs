//! Behavior tests: given these memory values, expect this choice.
//!
//! A case is saved in its `.behavior` file. It is run by giving a fresh
//! [`Runner`] the values and one update, with no game: every task it starts
//! keeps running and every condition graph says yes. What it then runs, and
//! the plan it made, are compared with what the case expects. A Pick One
//! chooses by the same seed each time.

use std::sync::Arc;

use serde_json::Value as Json;

use crate::document::{Behavior, Case};
use crate::runner::{Begun, Given, Host, RunId, Runner, Task};
use crate::tree::{self, GraphRef, Tree, Value, What};

struct Quiet;

impl Host for Quiet {
    fn start(&mut self, _: RunId, _: Task<'_>, _: &Given) -> Begun {
        Begun::Running
    }

    fn stop(&mut self, _: RunId) {}

    fn ask(&mut self, _: &GraphRef, _: &Given) -> bool {
        true
    }
}

/// What a behavior comes to with some values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// The cards that run with nothing under them running.
    pub cards: Vec<String>,
    /// The actions of each plan, in order.
    pub plan: Vec<String>,
}

/// What `tree` chooses with `values`, by memory id; other values keep their
/// defaults.
pub fn choose<'a>(
    tree: &Arc<Tree>,
    values: impl Iterator<Item = (&'a String, &'a Json)>,
) -> Choice {
    let mut runner = Runner::new(tree.clone(), 0);
    for (id, json) in values {
        if let Some(slot) = tree.memory.iter().position(|slot| slot.id == *id) {
            runner.set(slot, Value::read(tree.memory[slot].value_type, json));
        }
    }
    runner.update(0.0, &mut Quiet);
    let mut choice = Choice::default();
    for (index, card) in tree.cards.iter().enumerate() {
        if let (What::Plan(spec), Some(plan)) = (&card.what, runner.plan_of(index)) {
            let ids = plan.way.iter();
            choice
                .plan
                .extend(ids.map(|&n| tree.cards[spec.actions[usize::from(n)].card].id.clone()));
        }
        if let Some(plan) = runner.network_plan_of(index) {
            let ids = plan.way.iter();
            choice
                .plan
                .extend(ids.map(|&n| tree.cards[card.children[usize::from(n)]].id.clone()));
        }
        let is_leaf = !card.children.iter().any(|&child| runner.is_active(child));
        if runner.is_active(index) && is_leaf {
            choice.cards.push(card.id.clone());
        }
    }
    choice
}

/// The names of cards, for a sentence.
fn named(tree: &Tree, ids: &[String], between: &str) -> String {
    if ids.is_empty() {
        return "nothing".into();
    }
    let names = ids.iter().map(|id| {
        let card = tree.cards.iter().find(|card| card.id == *id);
        card.map_or(id.as_str(), |card| &card.name)
    });
    names.collect::<Vec<_>>().join(between)
}

/// Why `case` does not pass; nothing when it does.
pub fn failure(tree: &Arc<Tree>, case: &Case) -> Option<String> {
    let found = choose(tree, case.values.iter());
    let name = if case.name.is_empty() {
        &case.id
    } else {
        &case.name
    };
    if found.cards != case.cards {
        return Some(format!(
            "test `{name}`: expected {} to run, and {} does",
            named(tree, &case.cards, ", "),
            named(tree, &found.cards, ", ")
        ));
    }
    (found.plan != case.plan).then(|| {
        format!(
            "test `{name}`: expected the plan {}, and got {}",
            named(tree, &case.plan, " > "),
            named(tree, &found.plan, " > ")
        )
    })
}

/// Run every case of `behavior`, the file `name`, which may run others that
/// `open` gives. A behavior that cannot run fails as a whole.
pub fn run(
    name: &str,
    behavior: &Behavior,
    open: &dyn Fn(&str) -> Option<Behavior>,
) -> Result<(), Vec<String>> {
    let (tree, problems) = tree::build(name, behavior, open);
    let Some(tree) = tree else {
        return Err(problems
            .into_iter()
            .map(|problem| problem.message)
            .collect());
    };
    let tree = Arc::new(tree);
    let cases = behavior.cases.iter();
    let failed: Vec<String> = cases.filter_map(|case| failure(&tree, case)).collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed)
    }
}
