//! Changing a behavior, and showing it: the editor's side of the file, with
//! nothing of a window in it.
//!
//! The tree arranges itself. A card's place follows from its order
//! ([`place`]), and moving a card is changing its order ([`take`]).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value as Json;

use crate::document::{
    Behavior, Condition, Does, Effect, GraphKind, Input, Is, Made, MemoryValue, Node, Param,
    TaskGraph,
};
use crate::kinds::{self, Holds};
use crate::library;

/// Between a card and its branches, and between one branch and the next.
const ACROSS: f64 = 60.0;
const DOWN: f64 = 14.0;

/// The tree as it was left on a canvas.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    /// Each card with how far down it is.
    pub cards: Vec<(String, Node, f64)>,
    /// From a card to one of its branches; the last to reach a card has it.
    pub wires: Vec<(String, String)>,
    pub root: Option<String>,
    /// A card that was dropped onto another, to become its branch.
    pub onto: Option<(String, String)>,
}

/// Make the behavior what is on the canvas: branches in the order they stand,
/// from the top.
pub fn take(behavior: &mut Behavior, seen: Seen) {
    let height: BTreeMap<&str, f64> = seen
        .cards
        .iter()
        .map(|(id, _, y)| (id.as_str(), *y))
        .collect();
    let mut above: BTreeMap<&str, &str> = BTreeMap::new();
    for (from, to) in seen
        .wires
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
    {
        if height.contains_key(from) && height.contains_key(to) && !is_under(&above, from, to) {
            above.insert(to, from);
        }
    }
    let mut last = None;
    if let Some((card, onto)) = seen
        .onto
        .as_ref()
        .map(|(card, onto)| (card.as_str(), onto.as_str()))
    {
        let takes_branches = seen
            .cards
            .iter()
            .any(|(id, node, _)| id == onto && holds_branches(node));
        if takes_branches && !is_under(&above, onto, card) {
            above.insert(card, onto);
            last = Some(card);
        }
    }
    let mut branches: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (&card, &parent) in &above {
        branches.entry(parent).or_default().push(card);
    }
    for branches in branches.values_mut() {
        branches.sort_by(|a, b| {
            (Some(*a) == last)
                .cmp(&(Some(*b) == last))
                .then(height[a].total_cmp(&height[b]))
        });
    }
    behavior.root = seen
        .root
        .filter(|root| height.contains_key(root.as_str()) && !above.contains_key(root.as_str()));
    behavior.nodes = seen
        .cards
        .iter()
        .map(|(id, node, _)| {
            let children = branches
                .get(id.as_str())
                .into_iter()
                .flatten()
                .map(|id| (*id).to_owned())
                .collect();
            (
                id.clone(),
                Node {
                    children,
                    ..node.clone()
                },
            )
        })
        .collect();
}

/// Whether `card` is `of` or somewhere under it.
fn is_under(above: &BTreeMap<&str, &str>, card: &str, of: &str) -> bool {
    let mut at = Some(card);
    while let Some(card) = at {
        if card == of {
            return true;
        }
        at = above.get(card).copied();
    }
    false
}

pub fn holds_branches(node: &Node) -> bool {
    kinds::kind(&node.kind).is_some_and(|kind| kind.group == kinds::Group::Order)
}

// ── Task Networks ───────────────────────────────────────────────────────────

/// The card that leads to `card`.
pub fn parent<'b>(behavior: &'b Behavior, card: &str) -> Option<(&'b str, &'b Node)> {
    let mut nodes = behavior.nodes.iter();
    let (id, node) = nodes.find(|(_, node)| node.children.iter().any(|child| child == card))?;
    Some((id, node))
}

/// Whether `card` is a step of a method of a Task Network.
pub fn is_step(behavior: &Behavior, card: &str) -> bool {
    parent(behavior, card).is_some_and(|(_, over)| over.kind == kinds::METHOD)
}

/// The Task of a Task Network that `card` is, or is part of.
pub fn task_of<'b>(behavior: &'b Behavior, card: &str) -> Option<&'b Node> {
    let mut at = behavior.nodes.get_key_value(card)?;
    // No deeper than a step under a method under its Task.
    for _ in 0..3 {
        if at.1.kind == kinds::COMPOUND {
            return Some(at.1);
        }
        let (id, _) = parent(behavior, at.0)?;
        at = behavior.nodes.get_key_value(id)?;
    }
    None
}

/// The memory a card can name: the behavior's, and the parameters of the Task
/// it is part of.
fn known_to(behavior: &Behavior, card: &str) -> Option<Vec<MemoryValue>> {
    let params = &task_of(behavior, card)?.task_params;
    if params.is_empty() {
        return None;
    }
    let as_memory = |param: &Param| MemoryValue {
        id: param.id.clone(),
        name: param.name.clone(),
        value_type: param.value_type,
        ..MemoryValue::default()
    };
    let params = params.iter().map(as_memory);
    Some(behavior.memory.iter().cloned().chain(params).collect())
}

/// `behavior` as `card` sees it, to choose from and to name things by. Not to
/// be saved.
pub fn in_scope<'b>(behavior: &'b Behavior, card: &str) -> Cow<'b, Behavior> {
    match known_to(behavior, card) {
        None => Cow::Borrowed(behavior),
        Some(memory) => Cow::Owned(Behavior {
            memory,
            ..behavior.clone()
        }),
    }
}

/// The Tasks that a Do card of `behavior` can stand for, as it names them.
pub fn tasks(behavior: &Behavior) -> impl Iterator<Item = (&String, &Node)> {
    let nodes = behavior.nodes.iter();
    nodes.filter(|(_, node)| node.kind == kinds::COMPOUND)
}

/// A parameter for a Task that has none of its id or its name yet, nor a
/// memory value of its id.
pub fn fresh_task_param(behavior: &Behavior, held: &[Param]) -> Param {
    let in_memory = |id: &str| behavior.memory.iter().any(|value| value.id == id);
    Param {
        id: fresh_id("p", |id| {
            in_memory(id) || held.iter().any(|param| param.id == id)
        }),
        name: fresh_id("Value ", |name| held.iter().any(|param| param.name == name)),
        ..Param::default()
    }
}

/// A new card of a kind, or of a task graph of this behavior.
pub fn card(kind: &str, task: Option<&str>) -> Node {
    let settings = kinds::kind(kind).into_iter().flat_map(|kind| kind.fields);
    let settings = settings
        .filter_map(|field| Some((field.id.to_owned(), Input::Fixed(field.default_value()?))))
        .collect();
    Node {
        kind: kind.to_owned(),
        settings,
        task: task.map(str::to_owned),
        ..Node::default()
    }
}

/// An id of the form `n12` that `taken` does not have.
pub fn fresh_id(prefix: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|n| format!("{prefix}{n}"))
        .find(|id| !taken(id))
        .expect("there are more numbers than cards")
}

/// The behavior's trees, the one that runs first: the root, then the cards
/// nothing leads to.
pub fn tops(behavior: &Behavior) -> Vec<&str> {
    let led_to: BTreeSet<&str> = behavior
        .nodes
        .values()
        .flat_map(|node| &node.children)
        .map(String::as_str)
        .collect();
    let root = behavior
        .root
        .as_deref()
        .filter(|root| behavior.nodes.contains_key(*root));
    let loose = behavior
        .nodes
        .keys()
        .map(String::as_str)
        .filter(|id| !led_to.contains(id) && Some(*id) != root);
    root.into_iter().chain(loose).collect()
}

/// Every card with its depth, in the order they are tried.
pub fn outline(behavior: &Behavior) -> Vec<(&str, usize)> {
    fn walk<'b>(
        behavior: &'b Behavior,
        id: &'b str,
        depth: usize,
        seen: &mut HashSet<&'b str>,
        out: &mut Vec<(&'b str, usize)>,
    ) {
        let Some(node) = behavior.nodes.get(id) else {
            return;
        };
        if seen.insert(id) {
            out.push((id, depth));
            for child in &node.children {
                walk(behavior, child, depth + 1, seen, out);
            }
        }
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for top in tops(behavior) {
        walk(behavior, top, 0, &mut seen, &mut out);
    }
    out
}

/// Where each card goes, by its size: branches to the right of their card,
/// from the top down, and the card beside the middle of them.
pub fn place(
    behavior: &Behavior,
    size: &dyn Fn(&str) -> (f64, f64),
) -> BTreeMap<String, (f64, f64)> {
    struct Placing<'b> {
        behavior: &'b Behavior,
        size: &'b dyn Fn(&str) -> (f64, f64),
        at: BTreeMap<String, (f64, f64)>,
    }
    impl Placing<'_> {
        /// The height the branch took.
        fn branch(&mut self, id: &str, x: f64, top: f64) -> f64 {
            let (width, height) = (self.size)(id);
            // Held before its branches are, so that a file with a circle ends.
            self.at.insert(id.to_owned(), (x, top));
            let behavior = self.behavior;
            let children = behavior.nodes[id]
                .children
                .iter()
                .filter(|child| behavior.nodes.contains_key(*child));
            let mut under = 0.0;
            for child in children {
                if !self.at.contains_key(child) {
                    under += if under > 0.0 { DOWN } else { 0.0 };
                    under += self.branch(child, x + width + ACROSS, top + under);
                }
            }
            if under >= height {
                self.at
                    .insert(id.to_owned(), (x, top + (under - height) * 0.5));
                return under;
            }
            // Branches shorter than their card stand beside its middle.
            let down = (height - under) * 0.5;
            if under > 0.0 {
                for child in &behavior.nodes[id].children {
                    self.shift(child, down, &mut HashSet::from([id.to_owned()]));
                }
            }
            height
        }

        fn shift(&mut self, id: &str, down: f64, seen: &mut HashSet<String>) {
            if !seen.insert(id.to_owned()) {
                return;
            }
            if let Some(at) = self.at.get_mut(id) {
                at.1 += down;
            }
            let behavior = self.behavior;
            for child in behavior
                .nodes
                .get(id)
                .into_iter()
                .flat_map(|node| &node.children)
            {
                self.shift(child, down, seen);
            }
        }
    }
    let mut placing = Placing {
        behavior,
        size,
        at: BTreeMap::new(),
    };
    let mut top = 0.0;
    for id in tops(behavior) {
        top += placing.branch(id, 0.0, top) + DOWN * 3.0;
    }
    // A circle nothing leads to is still shown.
    for id in behavior.nodes.keys() {
        if !placing.at.contains_key(id) {
            top += placing.branch(id, 0.0, top) + DOWN * 3.0;
        }
    }
    placing.at
}

// ── A card in words ─────────────────────────────────────────────────────────

pub fn title(behavior: &Behavior, node: &Node) -> String {
    if !node.name.is_empty() {
        return node.name.clone();
    }
    kind_title(behavior, node)
}

/// What it is, whatever its author calls it.
pub fn kind_title(behavior: &Behavior, node: &Node) -> String {
    if node.kind == kinds::GRAPH {
        let id = node.task.as_deref();
        let task = id.and_then(|id| behavior.task(id));
        let named = task.map(|task| task.name.clone());
        let named = named.or_else(|| id.and_then(library::placeholder));
        return named.unwrap_or_else(|| "A task that is gone".into());
    }
    if let Some(of) = node.of.as_deref().filter(|_| node.kind == kinds::USE) {
        let known = behavior.nodes.get(of).map(|task| title(behavior, task));
        let known = known.or_else(|| {
            let (file, _) = library::split(of)?;
            Some(format!("a Task of {}", library::stem(file)))
        });
        return format!("Do {}", known.as_deref().unwrap_or("a Task that is gone"));
    }
    kinds::kind(&node.kind).map_or_else(|| node.kind.clone(), |kind| kind.title.to_owned())
}

/// The lines of the card `id`: when it runs, what it does with its real
/// values, its limits, and what goes on beside it.
pub fn lines(behavior: &Behavior, id: &str) -> Vec<String> {
    let Some(node) = behavior.nodes.get(id) else {
        return Vec::new();
    };
    let of = node.of.as_ref().and_then(|of| behavior.nodes.get(of));
    let of = of.filter(|_| node.kind == kinds::USE);
    let is_step = is_step(behavior, id);
    let scoped;
    let behavior = match known_to(behavior, id) {
        None => behavior,
        Some(memory) => {
            // What the words below need of it.
            let tasks = behavior.tasks.iter().map(|task| TaskGraph {
                graph: Json::Null,
                ..task.clone()
            });
            scoped = Behavior {
                memory,
                tasks: tasks.collect(),
                ..Behavior::default()
            };
            &scoped
        }
    };
    let mut lines: Vec<String> = node
        .conditions
        .iter()
        .map(|condition| format!("if {}", condition_text(behavior, condition)))
        .collect();
    if node.kind == kinds::GRAPH {
        if let Some(task) = node.task.as_deref().and_then(|id| behavior.task(id)) {
            lines.extend(params_text(behavior, &task.params, &node.params));
        }
    } else if let Some(task) = of {
        lines.extend(params_text(behavior, &task.task_params, &node.params));
    } else if let Some(kind) = kinds::kind(&node.kind).filter(|kind| !kind.line.is_empty()) {
        let mut line = kind.line.to_owned();
        for field in kind.fields {
            let value = node.settings.get(field.id);
            let text = match value {
                Some(Input::Fixed(Json::String(id))) if field.holds == Holds::Memory => {
                    memory_name(behavior, id)
                }
                Some(value) => input_text(behavior, value),
                None => "…".into(),
            };
            line = line.replace(&format!("{{{}}}", field.id), &text);
        }
        lines.push(line);
    }
    lines.extend(node.goals.iter().map(|goal| {
        let wants: Vec<String> = goal
            .wants
            .iter()
            .map(|want| condition_text(behavior, want))
            .collect();
        format!("goal: {}", wants.join(" and "))
    }));
    if let Some(action) = &node.action {
        let effects: Vec<String> = action
            .effects
            .iter()
            .map(|effect| effect_text(behavior, effect))
            .collect();
        let effects = effects.join(" and ");
        // A Task Network goes by the order of its methods, not by cost.
        if !is_step {
            lines.push(format!("then {effects}, costs {}", action.cost));
        } else if !effects.is_empty() {
            lines.push(format!("then {effects}"));
        }
    }
    if let Some(score) = &node.score {
        let value = input_text(behavior, &score.value);
        lines.push(if score.curve.is_empty() {
            format!("scores {value}")
        } else {
            format!("scores {value} on a curve")
        });
    }
    let limits = &node.limits;
    let mut held = Vec::new();
    if let Some(seconds) = limits.cooldown {
        held.push(format!("rests {} s", number(seconds)));
    }
    if let Some(seconds) = limits.time_limit {
        held.push(format!("at most {} s", number(seconds)));
    }
    match limits.repeat {
        Some(0) => held.push("over and over".into()),
        Some(times) => held.push(format!("{times} times")),
        None => {}
    }
    if limits.invert {
        held.push("success and failure swapped".into());
    }
    if limits.ignore_failure {
        held.push("failure ignored".into());
    }
    if !held.is_empty() {
        lines.push(held.join(", "));
    }
    lines.extend(node.meanwhile.iter().map(|beside| {
        let task = behavior.task(&beside.task).map(|task| task.name.clone());
        let task = task.or_else(|| library::placeholder(&beside.task));
        let task = task.unwrap_or_else(|| "a task that is gone".into());
        format!("meanwhile {task}, every {} s", number(beside.every))
    }));
    lines
}

fn params_text(
    behavior: &Behavior,
    params: &[Param],
    given: &BTreeMap<String, Input>,
) -> Option<String> {
    let params = params.iter().map(|param| {
        let value = given
            .get(&param.id)
            .cloned()
            .or_else(|| param.default.clone().map(Input::Fixed));
        format!(
            "{}: {}",
            param.name,
            value.map_or_else(|| "…".into(), |value| input_text(behavior, &value))
        )
    });
    let text = params.collect::<Vec<_>>().join(", ");
    (!text.is_empty()).then_some(text)
}

pub fn condition_text(behavior: &Behavior, condition: &Condition) -> String {
    if let Some(graph) = &condition.graph {
        let task = behavior
            .tasks
            .iter()
            .find(|task| task.id == *graph && task.kind == GraphKind::Condition);
        let named = task.map(|task| task.name.clone());
        let named = named.or_else(|| library::placeholder(graph));
        return named.unwrap_or_else(|| "a condition that is gone".into());
    }
    let value = condition
        .value
        .as_deref()
        .map_or_else(|| "…".into(), |id| memory_name(behavior, id));
    let than = || {
        condition
            .than
            .as_ref()
            .map_or_else(|| "…".into(), |than| input_text(behavior, than))
    };
    match condition.is {
        Is::Set => format!("{value} is set"),
        Is::NotSet => format!("{value} is not set"),
        Is::Equal => format!("{value} is {}", than()),
        Is::NotEqual => format!("{value} is not {}", than()),
        Is::More => format!("{value} > {}", than()),
        Is::Less => format!("{value} < {}", than()),
    }
}

pub fn effect_text(behavior: &Behavior, effect: &Effect) -> String {
    let value = memory_name(behavior, &effect.value);
    let what = match effect.does {
        Does::Set => format!(
            "{value} is {}",
            effect.to.as_ref().map_or_else(|| "…".into(), json_text)
        ),
        Does::Clear => format!("{value} is not set"),
        Does::Fill => format!("{value} is set"),
        Does::Add => format!(
            "{value} changes by {}",
            effect.to.as_ref().map_or_else(|| "…".into(), json_text)
        ),
    };
    match effect.made {
        Made::Written => what,
        Made::Expected => format!("{what} (expected)"),
        Made::Hoped => format!("{what} (hoped)"),
    }
}

pub fn memory_name(behavior: &Behavior, id: &str) -> String {
    let value = behavior.memory.iter().find(|value| value.id == id);
    value.map_or_else(|| "a value that is gone".into(), |value| value.name.clone())
}

pub fn input_text(behavior: &Behavior, input: &Input) -> String {
    match input {
        Input::Memory(from) => memory_name(behavior, &from.memory),
        Input::Fixed(json) => json_text(json),
    }
}

fn json_text(json: &Json) -> String {
    match json {
        Json::Null => "…".into(),
        Json::Bool(yes) => if *yes { "yes" } else { "no" }.into(),
        Json::Number(n) => number(n.as_f64().unwrap_or_default()),
        // A file by its name alone.
        Json::String(text) => {
            let name = text.rsplit(['/', '\\']).next().unwrap_or(text);
            let name = if name.len() < text.len() {
                name.split_once('.').map_or(name, |(stem, _)| stem)
            } else {
                name
            };
            if name.is_empty() {
                "…".into()
            } else {
                name.to_owned()
            }
        }
        Json::Array(parts) => parts.iter().map(json_text).collect::<Vec<_>>().join(", "),
        Json::Object(_) => "…".into(),
    }
}

pub fn number(number: f64) -> String {
    let text = format!("{number:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn behavior() -> Behavior {
        serde_json::from_value(json!({
            "version": 1, "root": "a",
            "memory": [{"id": "m1", "name": "Target", "type": "object"}],
            "nodes": {
                "a": {"kind": "selector", "children": ["b", "c", "d"]},
                "b": {"kind": "move_to", "settings": {"to": {"memory": "m1"}, "within": 2.5, "speed": "run"},
                      "conditions": [{"value": "m1", "is": "set"}], "limits": {"cooldown": 1.5}},
                "c": {"kind": "sequence", "children": ["e"], "kept": 1},
                "d": {"kind": "wait"}, "e": {"kind": "wait"}, "loose": {"kind": "wait"}
            }
        })).unwrap()
    }

    fn seen(behavior: &Behavior) -> Seen {
        let at = place(behavior, &|_| (100.0, 40.0));
        Seen {
            cards: behavior
                .nodes
                .iter()
                .map(|(id, node)| (id.clone(), node.clone(), at[id].1))
                .collect(),
            wires: behavior
                .nodes
                .iter()
                .flat_map(|(id, node)| {
                    node.children
                        .iter()
                        .map(|child| (id.clone(), child.clone()))
                })
                .collect(),
            root: behavior.root.clone(),
            onto: None,
        }
    }

    #[test]
    fn what_is_shown_is_what_is_saved() {
        let before = behavior();
        let mut after = before.clone();
        take(&mut after, seen(&before));
        assert_eq!(before, after);
    }

    #[test]
    fn a_card_moved_past_its_neighbour_changes_order_and_one_dropped_on_another_moves_there() {
        let mut behavior = behavior();
        let mut moved = seen(&behavior);
        moved.cards.iter_mut().find(|(id, ..)| id == "d").unwrap().2 = -100.0;
        take(&mut behavior, moved);
        assert_eq!(behavior.nodes["a"].children, ["d", "b", "c"]);

        let onto = Seen {
            onto: Some(("b".into(), "c".into())),
            ..seen(&behavior)
        };
        take(&mut behavior, onto);
        assert_eq!(behavior.nodes["a"].children, ["d", "c"]);
        assert_eq!(behavior.nodes["c"].children, ["e", "b"]);

        // Not into itself, nor onto a card that has no branches.
        for onto in [("a", "c"), ("d", "e")] {
            let before = behavior.clone();
            let onto = Seen {
                onto: Some((onto.0.into(), onto.1.into())),
                ..seen(&behavior)
            };
            take(&mut behavior, onto);
            assert_eq!(before, behavior);
        }
    }

    #[test]
    fn cards_never_overlap_and_a_file_with_a_circle_is_still_shown() {
        let mut behavior = behavior();
        behavior.nodes.insert(
            "x".into(),
            Node {
                children: vec!["y".into()],
                ..card("sequence", None)
            },
        );
        behavior.nodes.insert(
            "y".into(),
            Node {
                children: vec!["x".into()],
                ..card("sequence", None)
            },
        );
        let size = |id: &str| {
            if id == "c" {
                (100.0, 200.0)
            } else {
                (150.0, 40.0)
            }
        };
        let at = place(&behavior, &size);
        assert_eq!(at.len(), behavior.nodes.len());
        let boxes: Vec<_> = at.iter().map(|(id, at)| (id, *at, size(id))).collect();
        for (i, (a, p, s)) in boxes.iter().enumerate() {
            for (b, q, t) in &boxes[i + 1..] {
                let apart =
                    p.0 + s.0 <= q.0 || q.0 + t.0 <= p.0 || p.1 + s.1 <= q.1 || q.1 + t.1 <= p.1;
                assert!(apart, "{a} and {b} overlap: {p:?} {q:?}");
            }
        }
    }

    #[test]
    fn a_card_says_what_it_does() {
        let behavior = behavior();
        assert_eq!(
            lines(&behavior, "b"),
            [
                "if Target is set",
                "to Target, within 2.5 m, run",
                "rests 1.5 s"
            ]
        );
        assert_eq!(
            outline(&behavior),
            [
                ("a", 0),
                ("b", 1),
                ("c", 1),
                ("e", 2),
                ("d", 1),
                ("loose", 0)
            ]
        );
        for kind in kinds::KINDS {
            for part in kind.line.split('{').skip(1) {
                let id = part.split('}').next().unwrap();
                assert!(
                    kind.fields.iter().any(|field| field.id == id),
                    "{} says {id}, which it has not",
                    kind.id
                );
            }
        }
    }

    #[test]
    fn a_card_of_a_task_can_name_its_parameters() {
        let behavior: Behavior = serde_json::from_value(json!({
            "version": 1, "root": "n",
            "memory": [{"id": "m1", "name": "Weapon", "type": "object"}, {"id": "p2", "name": "Odd", "type": "text"}],
            "nodes": {
                "n": {"kind": "network", "children": ["t", "r"]},
                "t": {"kind": "compound", "name": "Fetch", "children": ["m"]},
                "m": {"kind": "method", "children": ["u"]},
                "u": {"kind": "use", "of": "r", "params": {"p1": {"memory": "m1"}}},
                "r": {"kind": "compound", "name": "Reach", "children": ["w"],
                      "task_params": [{"id": "p1", "name": "Thing", "type": "object"}]},
                "w": {"kind": "method", "children": ["go"], "conditions": [{"value": "p1", "is": "set"}]},
                "go": {"kind": "move_to", "settings": {"to": {"memory": "p1"}, "within": 1.0, "speed": "run"},
                       "action": {"cost": 1, "effects": [{"value": "p1", "do": "clear"}]}}
            }
        }))
        .unwrap();
        assert_eq!(lines(&behavior, "w"), ["if Thing is set"]);
        assert_eq!(
            lines(&behavior, "go"),
            ["to Thing, within 1 m, run", "then Thing is not set"]
        );
        assert_eq!(lines(&behavior, "u"), ["Thing: Weapon"]);
        assert_eq!(kind_title(&behavior, &behavior.nodes["u"]), "Do Reach");
        assert_eq!(in_scope(&behavior, "go").memory.len(), 3);
        assert_eq!(in_scope(&behavior, "u").memory.len(), 2);
        assert!(is_step(&behavior, "u") && !is_step(&behavior, "w"));
        let held = &behavior.nodes["r"].task_params;
        // `p2` is a memory value.
        assert_eq!(fresh_task_param(&behavior, held).id, "p3");
    }
}
