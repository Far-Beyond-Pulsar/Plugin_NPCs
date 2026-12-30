//! What an NPC decided, as sentences for whoever watches it.

use crate::document::Is;
use crate::edit::number;
use crate::htn;
use crate::plan::NoPlan;
use crate::runner::{Decision, Did, Replan, Runner};
use crate::tree::{NetworkSpec, Source, Test, Tree, Value, What};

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
    comparison(tree, slot, is, than, object)
}

/// A comparison of a memory value, in words.
pub fn comparison(
    tree: &Tree,
    slot: usize,
    is: Is,
    than: &Source,
    object: &dyn Fn(u64) -> String,
) -> String {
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

fn goal_name(tree: &Tree, card: usize, goal: usize) -> &str {
    match &tree.cards[card].what {
        What::Plan(plan) => plan.goals.get(goal).map_or("", |goal| &goal.name),
        _ => "",
    }
}

/// The facts in `bits` of the Plan card `card`, each in words.
pub fn facts(tree: &Tree, card: usize, bits: u64, object: &dyn Fn(u64) -> String) -> Vec<String> {
    let What::Plan(plan) = &tree.cards[card].what else {
        return Vec::new();
    };
    plan.facts
        .iter()
        .enumerate()
        .filter(|(n, _)| bits & (1 << n) != 0)
        .map(|(_, fact)| comparison(tree, fact.slot, fact.is, &fact.than, object))
        .collect()
}

/// Why a search of the Plan card `card` found no plan.
pub fn no_plan(tree: &Tree, card: usize, why: NoPlan, object: &dyn Fn(u64) -> String) -> String {
    match why {
        NoPlan::Missing(missing) => format!(
            "nothing brings about that {}",
            facts(tree, card, missing, object).join(" and ")
        ),
        NoPlan::NoOrder => "no order of its actions gets there".into(),
        NoPlan::TooWide => "there are too many orders to try".into(),
        NoPlan::TooLong => format!("it would take more than {} steps", crate::plan::STEPS),
    }
}

/// Why a search of a Task Network found no plan.
pub fn no_way(why: htn::NoPlan) -> String {
    match why {
        htn::NoPlan::NoWay => "no way through its methods fits".into(),
        htn::NoPlan::TooMany => format!("there are more than {} methods to try", htn::ENTERED),
        htn::NoPlan::TooLong => format!("it would take more than {} steps", htn::STEPS),
        htn::NoPlan::TooDeep => format!("its Tasks go more than {} deep", htn::DEPTH),
    }
}

/// A way of doing a Task that a Task Network looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    /// How far inside other Tasks its own is, from 1.
    pub depth: usize,
    pub task: String,
    pub method: String,
    /// The method's card.
    pub card: String,
    /// What stopped it; none for a way of the plan.
    pub stopped: Option<String>,
}

/// What a search of the Task Network `spec` in `tree` tried, in its order.
pub fn ways(
    tree: &Tree,
    spec: &NetworkSpec,
    tried: &[htn::Tried],
    object: &dyn Fn(u64) -> String,
) -> Vec<Way> {
    let tried = tried.iter().map(|tried| {
        let method = &spec.methods[usize::from(tried.method)];
        Way {
            depth: usize::from(tried.depth),
            task: spec.tasks[usize::from(tried.task)].name.clone(),
            method: method.name.clone(),
            card: method.card.clone(),
            stopped: tried.stopped.map(|stop| stopped(tree, spec, stop, object)),
        }
    });
    tried.collect()
}

fn stopped(
    tree: &Tree,
    spec: &NetworkSpec,
    stop: htn::Stop,
    object: &dyn Fn(u64) -> String,
) -> String {
    let needs = |what: String| match stop.step {
        Some(step) => format!("{} would need {what}", spec.steps[usize::from(step)].name),
        None => format!("needs {what}"),
    };
    match stop.why {
        htn::Why::Facts(missing) => {
            let facts = spec.facts.iter().enumerate();
            let missing = facts.filter(|(n, _)| missing & (1 << n) != 0);
            let missing =
                missing.map(|(_, fact)| comparison(tree, fact.slot, fact.is, &fact.than, object));
            needs(missing.collect::<Vec<_>>().join(" and "))
        }
        htn::Why::Counter(check) => {
            let slot = spec.counters[usize::from(check.counter)];
            let than = &spec.operands[usize::from(check.than)];
            needs(comparison(tree, slot, check.is, than, object))
        }
        htn::Why::Unusable => match stop.step {
            Some(step) => format!(
                "{} rests, is left out for a while, or its condition says no",
                spec.steps[usize::from(step)].name
            ),
            None => "its condition says no".into(),
        },
        htn::Why::Never => "what its Task was given rules it out".into(),
        htn::Why::TooLong => format!("it would take more than {} steps", htn::STEPS),
        htn::Why::TooDeep => format!("its Tasks go more than {} deep", htn::DEPTH),
        htn::Why::Itself => "it comes back to its own Task with nothing changed".into(),
        htn::Why::NoMethod => "it needs a Task that has no method".into(),
    }
}

/// The ways the Task Networks being run passed over when they last planned,
/// a line each.
pub fn passed_over(runner: &Runner, object: &dyn Fn(u64) -> String) -> Vec<String> {
    let tree = runner.tree();
    let cards = tree.cards.iter().enumerate();
    let networks = cards.filter_map(|(card, it)| match &it.what {
        // One that found no way has ended, and is what one wants to know of.
        What::Network { spec, .. } => Some((spec, runner.network_trace_of(card)?)),
        _ => None,
    });
    let lines = networks.flat_map(|(spec, tried)| {
        let ways = ways(tree, spec, &tried, object).into_iter();
        ways.filter_map(|way| {
            let why = way.stopped?;
            Some(format!("{}, {}: {why}", way.task, way.method))
        })
    });
    lines.collect()
}

/// What each branch of a running Best Score card is worth, by its id.
pub fn scores(runner: &Runner) -> Vec<(String, String)> {
    let tree = runner.tree();
    let cards = tree.cards.iter().enumerate();
    cards
        .filter(|(card, it)| runner.is_active(*card) && matches!(it.what, What::BestScore { .. }))
        .flat_map(|(_, it)| &it.children)
        .map(|&child| {
            let score = number(runner.score_of(child));
            (tree.cards[child].id.clone(), score)
        })
        .collect()
}

/// The names of a plan's steps, the one being taken in brackets.
fn in_order<'a>(names: impl Iterator<Item = &'a str>, at: usize) -> String {
    let steps: Vec<String> = names
        .enumerate()
        .map(|(n, name)| {
            if n == at {
                format!("[{name}]")
            } else {
                name.to_owned()
            }
        })
        .collect();
    steps.join(" > ")
}

/// The plans being carried out, a line each: the goal or the card and the
/// steps.
pub fn plans(runner: &Runner) -> Vec<String> {
    let tree = runner.tree();
    let cards = 0..tree.cards.len();
    cards
        .filter_map(|card| {
            if let Some(plan) = runner.network_plan_of(card) {
                let children = &tree.cards[card].children;
                let names = plan
                    .way
                    .iter()
                    .map(|&n| tree.cards[children[usize::from(n)]].name.as_str());
                let steps = in_order(names, plan.at);
                return Some(format!("{}: {steps}", tree.cards[card].name));
            }
            let (What::Plan(spec), Some(plan)) = (&tree.cards[card].what, runner.plan_of(card))
            else {
                return None;
            };
            let names = plan
                .way
                .iter()
                .map(|&n| tree.cards[spec.actions[n as usize].card].name.as_str());
            let goal = &spec.goals[plan.goal].name;
            Some(format!("{goal}: {}", in_order(names, plan.at)))
        })
        .collect()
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
        Did::Planned { goal, steps } => {
            format!(
                "{}: {steps} steps to {}",
                card(about),
                goal_name(tree, about, goal)
            )
        }
        Did::NoPlan { goal, why } => format!(
            "{}: no way to {}, {}",
            card(about),
            goal_name(tree, about, goal),
            no_plan(tree, about, why, object)
        ),
        Did::Replanned { cause } => format!(
            "{} planned again: {}",
            card(about),
            match cause {
                Replan::Changed => "what it knows changed",
                Replan::Higher => "a more important goal can be reached",
                Replan::Failed => "a step failed",
                Replan::Refused => "a step could not begin",
                Replan::NotBrought => "what a step was expected to bring about did not come",
                Replan::NotReached => "the goal still does not hold",
            }
        ),
        Did::Decomposed { steps } => format!("{}: a plan of {steps} steps", card(about)),
        Did::NoWay { why } => format!("{}: no plan, {}", card(about), no_way(why)),
        Did::LeftOut => format!("{} is left out for a while", card(about)),
        Did::Paused => format!("Paused before {}", card(about)),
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
