//! A behavior on the shared graph canvas.
//!
//! [`show`] makes the graph from the behavior and [`read`] makes the
//! behavior's order from what became of that graph, whatever was done to it:
//! dragging, wiring, deleting, pasting. The canvas holds no fact of its own.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use graphy::{
    Compatibility, Connection, ConnectionType, DataType, GraphDescription, NodeInstance,
    PinInstance, PinRef, Position, TypeResolver,
};
use graphy_gpui::{
    CatalogEntry, DragMatch, GraphProfile, MacroTarget, canvas::GpuiProfile,
    profile::default_can_connect,
};
use graphy_render::geom::{Color, rgba};
use graphy_render::presenter::{NodePresentation, PinStyle, Presenter};
use graphy_render::{PinShape, PinSide};
use npcs_behavior::document::{Behavior, GraphKind, Node};
use npcs_behavior::edit::{self, Seen};
use npcs_behavior::kinds::{self, GRAPH, Group};
use npcs_behavior::library::Library;
use serde_json::{Value, json};

/// Where the tree begins. It is no card and cannot be deleted.
pub const START: &str = "start";
const BRANCH: &str = "npcs.branch";
const LINE: &str = "npcs.line";
const IN: &str = "in";
const OUT: &str = "out";

const fn opaque(r: u8, g: u8, b: u8) -> Color {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

pub(super) const ORDER: Color = opaque(0x60, 0xA5, 0xFA);
const TASK: Color = opaque(0x4A, 0xDE, 0x80);
pub(super) const OWN: Color = opaque(0xC0, 0x84, 0xFC);
const BAD: Color = opaque(0xEF, 0x44, 0x44);
const PLAIN: Color = opaque(0x8B, 0x8B, 0x8B);

/// What to say about cards beside what they are.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    /// Cards with something to fix.
    pub bad: Vec<String>,
    /// Cards that run in the watched game.
    pub active: Vec<String>,
    /// What cards under a Best Score are worth in the watched game.
    pub scores: Vec<(String, String)>,
    /// Cards with a breakpoint.
    pub breaks: Vec<String>,
    /// The card the watched NPC is held before.
    pub held: Option<String>,
}

pub fn color(kind: &str) -> Color {
    match kinds::kind(kind).map(|kind| kind.group) {
        Some(Group::Order) => ORDER,
        Some(Group::Task) => TASK,
        None if kind == GRAPH => OWN,
        None => PLAIN,
    }
}

fn card(behavior: &Behavior, id: &str, node: &Node, marks: &Marks) -> NodeInstance {
    let mut shown = NodeInstance::new(id, &node.kind, Position::new(0.0, 0.0));
    shown.add_input_pin(IN, DataType::typed(BRANCH));
    let mut lines = edit::lines(behavior, node);
    if let Some((_, score)) = marks.scores.iter().find(|(card, _)| card == id) {
        lines.push(format!("score now {score}"));
    }
    if marks.held.as_deref() == Some(id) {
        lines.push("● paused before this".into());
    } else if marks.breaks.iter().any(|card| card == id) {
        lines.push("● breakpoint".into());
    }
    for line in 1..lines.len() {
        shown.add_input_pin(format!("line_{line}"), DataType::typed(LINE));
    }
    if edit::holds_branches(node) {
        shown.add_output_pin(OUT, DataType::typed(BRANCH));
    }
    let alone = Node {
        children: Vec::new(),
        ..node.clone()
    };
    let mut say = |key: &str, value: Value| drop(shown.properties.insert(key.into(), value));
    say("card", serde_json::to_value(alone).unwrap_or_default());
    say("title", json!(super::title_shown(behavior, node)));
    say("lines", json!(lines));
    if !node.name.is_empty() {
        say("kind", json!(super::kind_shown(behavior, node)));
    }
    say("bad", json!(marks.bad.iter().any(|bad| bad == id)));
    say(
        "active",
        json!(marks.active.iter().any(|active| active == id)),
    );
    shown
}

fn wire(from: &str, to: &str) -> Connection {
    Connection::new(from, OUT, to, IN, ConnectionType::Data)
}

/// The behavior as a graph, before it is arranged.
pub fn show(behavior: &Behavior, marks: &Marks) -> GraphDescription {
    let mut graph = GraphDescription::new("behavior");
    let mut start = NodeInstance::new(START, START, Position::new(0.0, 0.0));
    start.add_output_pin(OUT, DataType::typed(BRANCH));
    graph.nodes.insert(START.into(), start);
    for (id, node) in &behavior.nodes {
        graph
            .nodes
            .insert(id.clone(), card(behavior, id, node, marks));
    }
    if let Some(root) = behavior
        .root
        .as_ref()
        .filter(|root| behavior.nodes.contains_key(*root))
    {
        graph.connections.push(wire(START, root));
    }
    for (id, node) in &behavior.nodes {
        let children = node
            .children
            .iter()
            .filter(|child| behavior.nodes.contains_key(*child));
        graph
            .connections
            .extend(children.map(|child| wire(id, child)));
    }
    graph
}

/// Put every card in its place, by the sizes the canvas gave them.
pub fn arrange(
    graph: &mut GraphDescription,
    behavior: &Behavior,
    size: &dyn Fn(&str) -> (f64, f64),
) {
    let (width, height) = size(START);
    for (id, (x, y)) in edit::place(behavior, size) {
        if let Some(node) = graph.nodes.get_mut(&id) {
            node.position = Position::new(x + width + 60.0, y);
        }
    }
    let root = behavior
        .root
        .as_ref()
        .and_then(|root| Some((graph.nodes.get(root)?.position.y, size(root).1)));
    if let (Some(start), Some((y, tall))) = (graph.nodes.get_mut(START), root) {
        start.position = Position::new(0.0, y + (tall - height) * 0.5);
    }
}

/// What the canvas holds now. `onto` is a card that was dropped on another.
pub fn read(graph: &GraphDescription, onto: Option<(String, String)>) -> Seen {
    let mut seen = Seen {
        onto,
        ..Seen::default()
    };
    for (id, node) in graph.nodes.iter().filter(|(id, _)| *id != START) {
        let card = node
            .properties
            .get("card")
            .and_then(|card| serde_json::from_value::<Node>(card.clone()).ok());
        if let Some(card) = card {
            seen.cards.push((
                id.clone(),
                Node {
                    children: Vec::new(),
                    ..card
                },
                node.position.y,
            ));
        }
    }
    // The graph holds its nodes in no order.
    seen.cards.sort_by(|a, b| a.0.cmp(&b.0));
    for connection in &graph.connections {
        if connection.source_node == START {
            seen.root = Some(connection.target_node.clone());
        } else {
            seen.wires.push((
                connection.source_node.clone(),
                connection.target_node.clone(),
            ));
        }
    }
    seen
}

/// The definition the node picker gives for a kind or a task graph.
pub fn definition(kind: &str, task: Option<&str>) -> String {
    task.map_or_else(|| kind.to_owned(), |task| format!("{GRAPH}:{task}"))
}

pub fn picked(definition: &str) -> Node {
    match definition.split_once(':') {
        Some((kind, task)) => edit::card(kind, Some(task)),
        None => edit::card(definition, None),
    }
}

/// Everything that can be added to this behavior.
pub fn catalog(behavior: &Behavior, library: &Library, file: &str) -> Vec<CatalogEntry> {
    let entry = |definition: String, title: &str, category: &str, help: &str, color| CatalogEntry {
        definition,
        title: title.to_owned(),
        category: super::shown(category),
        description: help.to_owned(),
        color: Some(color),
        inputs: Some(vec![DataType::typed(BRANCH)]),
        ..CatalogEntry::default()
    };
    let built = kinds::KINDS.iter().map(|kind| {
        let category = if kind.group == Group::Order {
            "Order"
        } else {
            "Tasks"
        };
        entry(
            definition(kind.id, None),
            &super::shown(kind.title),
            category,
            kind.help,
            color(kind.id),
        )
    });
    let own = behavior
        .tasks
        .iter()
        .filter(|task| task.kind == GraphKind::Task);
    let own = own.map(|task| {
        entry(
            definition(GRAPH, Some(&task.id)),
            &task.name,
            "Tasks of this behavior",
            "",
            OWN,
        )
    });
    let others = library
        .others(file)
        .filter(|(_, task)| task.kind == GraphKind::Task);
    let others = others.map(|(named, task)| {
        entry(
            definition(GRAPH, Some(&named)),
            &task.name,
            "Tasks of the library",
            &named,
            OWN,
        )
    });
    built.chain(own).chain(others).collect()
}

struct Resolver;

impl TypeResolver for Resolver {
    fn compatibility(&self, from: &DataType, to: &DataType) -> Compatibility {
        match (from, to) {
            (DataType::Data(from), DataType::Data(to))
                if from.type_string == BRANCH && to.type_string == BRANCH =>
            {
                Compatibility::Exact
            }
            _ => Compatibility::Incompatible("only a card can be a branch".into()),
        }
    }
}

/// Of a line on a card, in characters.
const LONGEST: usize = 64;

struct Cards;

impl Presenter for Cards {
    fn node(&self, node: &NodeInstance) -> NodePresentation {
        if node.id == START {
            return NodePresentation::card(super::shown("Start"), PLAIN);
        }
        let text = |key: &str| {
            node.properties
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let is = |key: &str| {
            node.properties
                .get(key)
                .and_then(Value::as_bool)
                .unwrap_or_default()
        };
        let bad = is("bad");
        let mut card = NodePresentation::card(
            text("title"),
            if bad { BAD } else { color(&node.node_type) },
        );
        card.subtitle = Some(text("kind").to_owned()).filter(|kind| !kind.is_empty());
        card.icon = bad.then_some('!');
        card.active = is("active");
        card.header_output = (!node.outputs.is_empty()).then_some(0);
        let chars = |text: &str| text.chars().count() as f32;
        card.min_width = chars(&card.title) * 7.5
            + card
                .subtitle
                .as_deref()
                .map_or(0.0, |kind| chars(kind) * 6.5 + 16.0)
            + 48.0;
        // Wide enough for what it says.
        let lines = node
            .properties
            .get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let longest = lines
            .map(|line| chars(line).min(LONGEST as f32))
            .fold(0.0, f32::max);
        card.min_width = card.min_width.max(longest * 6.2 + 44.0);
        card
    }

    fn pin(&self, _: &NodeInstance, pin: &PinInstance, _: PinSide) -> PinStyle {
        let line = matches!(pin.data_type(), DataType::Data(data) if data.type_string == LINE);
        PinStyle {
            shape: PinShape::Arrow,
            ringed: false,
            color: if line {
                rgba(0, 0, 0, 0.0)
            } else {
                rgba(0xA1, 0xA1, 0xAA, 1.0)
            },
        }
    }

    /// The rows of a card are its lines.
    fn pin_label(&self, node: &NodeInstance, pin: &PinInstance, side: PinSide) -> String {
        if side == PinSide::Output {
            return String::new();
        }
        let row = node
            .inputs
            .iter()
            .position(|input| input.id == pin.id)
            .unwrap_or_default();
        let line = node
            .properties
            .get("lines")
            .and_then(|lines| lines.get(row)?.as_str())
            .unwrap_or_default();
        if line.chars().count() > LONGEST {
            line.chars().take(LONGEST - 1).chain(['…']).collect()
        } else {
            line.to_owned()
        }
    }

    fn pin_tooltip(&self, _: &NodeInstance, _: &PinInstance, _: PinSide) -> Option<String> {
        None
    }
}

/// What the canvas asks about behaviors.
pub struct BehaviorProfile {
    pub catalog: Arc<RwLock<Vec<CatalogEntry>>>,
}

impl GraphProfile for BehaviorProfile {
    fn id(&self) -> &str {
        "behavior"
    }

    fn presenter(&self) -> &dyn Presenter {
        &Cards
    }

    fn type_resolver(&self) -> &dyn TypeResolver {
        &Resolver
    }

    fn can_connect(
        &self,
        graph: &GraphDescription,
        from: &PinRef,
        to: &PinRef,
    ) -> Result<(), String> {
        default_can_connect(&Resolver, graph, from, to)?;
        let above: BTreeMap<&str, &str> = graph
            .connections
            .iter()
            .map(|wire| (wire.target_node.as_str(), wire.source_node.as_str()))
            .collect();
        let mut at = Some(from.node.as_str());
        for _ in 0..=graph.nodes.len() {
            match at {
                Some(card) if card == to.node => return Err("a card cannot be under itself".into()),
                Some(card) => at = above.get(card).copied(),
                None => break,
            }
        }
        Ok(())
    }

    fn catalog(&self) -> Vec<CatalogEntry> {
        self.catalog
            .read()
            .unwrap_or_else(|held| held.into_inner())
            .clone()
    }

    fn drag_match(&self, _: &CatalogEntry, _: &DataType) -> Option<DragMatch> {
        Some(DragMatch::Exact)
    }

    fn is_deletable(&self, node: &NodeInstance) -> bool {
        node.id != START
    }

    /// A card that runs a graph opens it.
    fn macro_target(&self, node: &NodeInstance) -> Option<MacroTarget> {
        let task = node.properties.get("card")?.get("task")?.as_str()?;
        Some(MacroTarget {
            graph_id: task.to_owned(),
        })
    }
}

impl GpuiProfile for BehaviorProfile {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_behavior_survives_the_canvas() {
        let behavior: Behavior = serde_json::from_value(json!({
            "version": 1, "root": "a", "memory": [{"id": "m", "name": "Target", "type": "object"}],
            "nodes": {
                "a": {"kind": "selector", "children": ["c", "b"], "from_a_plugin": 3},
                "b": {"kind": "wait", "settings": {"seconds": 1.0, "vary": 0.0}},
                "c": {"kind": "move_to", "name": "Chase", "settings": {"to": {"memory": "m"}}, "conditions": [{"value": "m", "is": "set"}]}
            }
        }))
        .unwrap();
        let mut graph = show(&behavior, &Marks::default());
        arrange(&mut graph, &behavior, &|_| (120.0, 50.0));
        let mut after = behavior.clone();
        edit::take(&mut after, read(&graph, None));
        assert_eq!(after, behavior);

        let node = &graph.nodes["c"];
        assert_eq!(Cards.node(node).title, "Chase");
        assert_eq!(
            Cards.pin_label(node, &node.inputs[0], PinSide::Input),
            "if Target is set"
        );
        assert_eq!(
            Cards.pin_label(node, &node.inputs[1], PinSide::Input),
            "to Target, within … m, …"
        );

        let profile = BehaviorProfile {
            catalog: Arc::default(),
        };
        let pin = |node: &str, pin: &str| PinRef {
            node: node.into(),
            pin: pin.into(),
        };
        assert!(
            profile
                .can_connect(&graph, &pin("a", OUT), &pin("a", IN))
                .is_err()
        );
        assert!(
            profile
                .can_connect(&graph, &pin("a", OUT), &pin("c", "line_1"))
                .is_err()
        );
        assert!(
            profile
                .can_connect(&graph, &pin(START, OUT), &pin("b", IN))
                .is_ok()
        );
    }
}
