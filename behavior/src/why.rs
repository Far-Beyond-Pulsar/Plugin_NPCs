//! What an NPC decided, as sentences for whoever watches it.

use crate::document::Is;
use crate::edit::number;
use crate::runner::{Decision, Did, Runner};
use crate::tree::{Source, Test, Tree, Value, What};

/// `object` names an object of the level.
pub fn value(value: &Value, object: &dyn Fn(u64) -> String) -> String {
    match value {
        Value::None => "not set".into(),
        Value::Number(it) => number(*it),
        Value::Integer(it) => it.to_string(),
        Value::YesNo(yes) => if *yes { "yes" } else { "no" }.into(),
        Value::Text(text) => format!("\"{text}\""),
        Value::Object(it) => object(*it),
        Value::Position(at) => at.map(number).join(", "),
    }
}

fn condition(tree: &Tree, test: &Test, object: &dyn Fn(u64) -> String) -> String {
    let (slot, is, than) = match test {
        Test::Compare { slot, is, than } => (*slot, *is, than),
        Test::Graph { .. } => return "its condition".into(),
    };
    let name = &tree.memory[slot].name;
    let than = match than {
        Source::Slot(slot) => tree.memory[*slot].name.clone(),
        Source::Fixed(fixed) => value(fixed, object),
    };
    match is {
        Is::Set => format!("{name} is set"),
        Is::NotSet => format!("{name} is not set"),
        Is::Equal => format!("{name} is {than}"),
        Is::NotEqual => format!("{name} is not {than}"),
        Is::More => format!("{name} > {than}"),
        Is::Less => format!("{name} < {than}"),
    }
}

pub fn say(tree: &Tree, decision: &Decision, object: &dyn Fn(u64) -> String) -> String {
    let card = |card: usize| &*tree.cards[card].name;
    let about = decision.about;
    match decision.what {
        Did::Start => format!("{} began", card(about)),
        Did::End { ok: true } => format!("{} was done", card(about)),
        Did::End { ok: false } => format!("{} failed", card(about)),
        Did::Skip { condition: None } => {
            format!("{} was passed over: it rests", card(about))
        }
        Did::Skip { condition: Some(n) } => {
            let test = tree.cards[about].tests.get(n);
            let test = test.map_or_else(String::new, |(test, _)| condition(tree, test, object));
            format!("{} was passed over: it needs {test}", card(about))
        }
        Did::Stop => format!("{} stopped: its conditions no longer hold", card(about)),
        Did::MadeWay { to } => format!("{} made way for {}", card(about), card(to)),
        Did::TimeUp => format!("{} ran out of time", card(about)),
        Did::Set => format!("{} changed", tree.memory[about].name),
        Did::TooBusy => "It did more than one frame allows, and goes on in the next".into(),
    }
}

/// Why it does none of what comes before what it does now.
pub fn not_yet(runner: &Runner, object: &dyn Fn(u64) -> String) -> Vec<String> {
    let tree = runner.tree();
    let read = |source: &Source| match source {
        Source::Slot(slot) => runner.memory()[*slot].clone(),
        Source::Fixed(value) => value.clone(),
    };
    let fails = |test: &Test| match test {
        Test::Compare { slot, is, than } => {
            !Test::compare(*is, &runner.memory()[*slot], &read(than))
        }
        Test::Graph { .. } => false,
    };
    let selectors = (0..tree.cards.len())
        .filter(|&card| runner.is_active(card) && matches!(tree.cards[card].what, What::Selector));
    let passed = selectors.flat_map(|card| {
        let branches = tree.cards[card].children.iter().copied();
        branches.take_while(|&branch| !runner.is_active(branch))
    });
    let why = passed.map(|card| {
        let this = &tree.cards[card];
        let needs = this
            .tests
            .iter()
            .map(|(test, _)| test)
            .find(|test| fails(test));
        match needs {
            Some(test) => format!("{} needs {}", this.name, condition(tree, test, object)),
            None if !runner.is_cool(card) => format!("{} rests", this.name),
            None => format!("{} could not run", this.name),
        }
    });
    why.collect()
}
