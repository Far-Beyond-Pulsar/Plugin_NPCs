//! What a card can be, and the settings it has: one table for the
//! interpreter, the checks and the editor.

use serde_json::{Value, json};

use crate::document::ValueType;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Decides which of its branches run.
    Order,
    /// Does something.
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Holds {
    /// One of these, or a memory value that holds one.
    Any(&'static [ValueType]),
    Choice(&'static [&'static str]),
    /// A memory value to write.
    Memory,
    /// A project file with this ending.
    Asset(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub id: &'static str,
    pub title: &'static str,
    pub holds: Holds,
    /// JSON; empty for a field that has to be filled in.
    pub default: &'static str,
    pub help: &'static str,
}

impl Field {
    pub fn default_value(&self) -> Option<Value> {
        serde_json::from_str(self.default).ok()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Kind {
    pub id: &'static str,
    pub title: &'static str,
    pub group: Group,
    pub help: &'static str,
    /// What a card says it does, with its settings in it by id.
    pub line: &'static str,
    pub fields: &'static [Field],
}

const NUMBER: Holds = Holds::Any(&[ValueType::Number, ValueType::Integer]);
const PLACE: Holds = Holds::Any(&[ValueType::Object, ValueType::Position]);
const ANYTHING: Holds = Holds::Any(&[
    ValueType::Number,
    ValueType::Integer,
    ValueType::YesNo,
    ValueType::Text,
    ValueType::Object,
    ValueType::Position,
]);

const SPEED: Holds = Holds::Choice(&["walk", "run"]);
const SPEEDS: &str = "The speeds are the agent's.";

const fn field(
    id: &'static str,
    title: &'static str,
    holds: Holds,
    default: &'static str,
    help: &'static str,
) -> Field {
    Field {
        id,
        title,
        holds,
        default,
        help,
    }
}

/// The card that runs a task graph of this behavior; its fields are the
/// task's parameters.
pub const GRAPH: &str = "graph";
pub const RUN_BEHAVIOR: &str = "run_behavior";
/// The card that runs the branch worth most.
pub const BEST_SCORE: &str = "best_score";
/// The card that plans; its children are its actions.
pub const PLAN: &str = "plan";
/// The cards of a Task Network ([`crate::tree::network`]): the network, its
/// Tasks, their methods, and the card that stands for a Task in one.
pub const NETWORK: &str = "network";
pub const COMPOUND: &str = "compound";
pub const METHOD: &str = "method";
pub const USE: &str = "use";

pub const KINDS: &[Kind] = &[
    Kind {
        id: "selector",
        title: "Selector",
        group: Group::Order,
        help: "Tries its branches from the top and runs the first that can.",
        line: "",
        fields: &[],
    },
    Kind {
        id: "sequence",
        title: "Sequence",
        group: Group::Order,
        help: "Runs its steps in order and stops when one fails.",
        line: "",
        fields: &[],
    },
    Kind {
        id: "together",
        title: "Together",
        group: Group::Order,
        help: "Runs its branches at the same time.",
        line: "until {until} ended",
        fields: &[field(
            "until",
            "Ends when",
            Holds::Choice(&["all", "first"]),
            "\"all\"",
            "All branches have ended, or the first one.",
        )],
    },
    Kind {
        id: "pick_one",
        title: "Pick One",
        group: Group::Order,
        help: "Runs one of its branches, chosen at random by weight.",
        line: "",
        fields: &[],
    },
    Kind {
        id: BEST_SCORE,
        title: "Best Score",
        group: Group::Order,
        help: "Runs the branch with the highest score, and changes to another when that one is worth clearly more.",
        line: "switch when better by {margin}",
        fields: &[field(
            "margin",
            "Switch margin",
            NUMBER,
            "0.1",
            "How much more another branch has to score to take over.",
        )],
    },
    Kind {
        id: PLAN,
        title: "Plan",
        group: Group::Order,
        help: "Finds the order of its actions that makes its most important goal true, and runs them.",
        line: "",
        fields: &[field(
            "takes_over",
            "Takes over",
            Holds::Choice(&["yes", "no"]),
            "\"yes\"",
            "Under a Selector: the branches below make way when a goal can be planned.",
        )],
    },
    Kind {
        id: NETWORK,
        title: "Task Network",
        group: Group::Order,
        help: "Takes its first Task apart into steps that can all be taken, by the first method that fits, and runs them.",
        line: "",
        fields: &[field(
            "takes_over",
            "Takes over",
            Holds::Choice(&["yes", "no"]),
            "\"yes\"",
            "Under a Selector: the branches below make way when there is a plan.",
        )],
    },
    Kind {
        id: COMPOUND,
        title: "Task",
        group: Group::Order,
        help: "Something a Task Network is to get done: its methods, tried from the top.",
        line: "",
        fields: &[],
    },
    Kind {
        id: METHOD,
        title: "Method",
        group: Group::Order,
        help: "One way to do its Task: the steps, in order. Its conditions say when.",
        line: "",
        fields: &[],
    },
    Kind {
        id: USE,
        title: "Do",
        group: Group::Task,
        help: "A step that stands for a Task of the network.",
        line: "",
        fields: &[],
    },
    Kind {
        id: "move_to",
        title: "Move To",
        group: Group::Task,
        help: "Walks to a place, or to an object and after it when it moves.",
        line: "to {to}, within {within} m, {speed}",
        fields: &[
            field("to", "To", PLACE, "", "An object or a position."),
            field(
                "within",
                "Within",
                NUMBER,
                "0.5",
                "How near counts as there, metres.",
            ),
            field("speed", "Speed", SPEED, "\"walk\"", SPEEDS),
        ],
    },
    Kind {
        id: "follow_route",
        title: "Follow Route",
        group: Group::Task,
        help: "Walks the points of a patrol route, waiting at each as the route says. An NPC with a route of its own walks it around where its behavior began.",
        line: "along {route}, {speed}",
        fields: &[
            field(
                "route",
                "Route",
                Holds::Any(&[ValueType::Object]),
                "",
                "An object with a Patrol Route. Without one, its own.",
            ),
            field("speed", "Speed", SPEED, "\"walk\"", SPEEDS),
        ],
    },
    Kind {
        id: "wander",
        title: "Wander",
        group: Group::Task,
        help: "Walks to a place chosen at random.",
        line: "up to {range} m from {around}, {speed}",
        fields: &[
            field(
                "around",
                "Around",
                Holds::Choice(&["home", "here"]),
                "\"home\"",
                "Home is where it was when its behavior began.",
            ),
            field("range", "Range", NUMBER, "10.0", "Metres."),
            field("speed", "Speed", SPEED, "\"walk\"", SPEEDS),
        ],
    },
    Kind {
        id: "take_cover",
        title: "Take Cover",
        group: Group::Task,
        help: "Goes to the nearest place that cannot be seen from somewhere. Fails when there is none.",
        line: "from {from}, within {range} m, {speed}",
        fields: &[
            field("from", "From", PLACE, "", "Whom or what it hides from."),
            field(
                "range",
                "Range",
                NUMBER,
                "20.0",
                "How far it looks, metres.",
            ),
            field("speed", "Speed", SPEED, "\"run\"", SPEEDS),
        ],
    },
    Kind {
        id: "get_away",
        title: "Get Away",
        group: Group::Task,
        help: "Goes where it is further from something. Fails when it is cornered.",
        line: "from {from}, {range} m, {speed}",
        fields: &[
            field("from", "From", PLACE, "", "Whom or what it flees."),
            field(
                "range",
                "Range",
                NUMBER,
                "15.0",
                "How far it goes at most, metres.",
            ),
            field("speed", "Speed", SPEED, "\"run\"", SPEEDS),
        ],
    },
    Kind {
        id: "get_a_view",
        title: "Get a View",
        group: Group::Task,
        help: "Goes to the nearest place it can see something from. Fails when there is none.",
        line: "of {of}, within {range} m, {speed}",
        fields: &[
            field("of", "Of", PLACE, "", "Whom or what it wants to see."),
            field(
                "range",
                "Range",
                NUMBER,
                "20.0",
                "How far it looks, metres.",
            ),
            field("speed", "Speed", SPEED, "\"run\"", SPEEDS),
        ],
    },
    Kind {
        id: "use_spot",
        title: "Use Spot",
        group: Group::Task,
        help: "Takes the nearest free activity spot, walks there and stays. Nobody else takes it until this card ends. Fails when none is free.",
        line: "{kind} within {range} m, {stay} s, {speed}",
        fields: &[
            field(
                "kind",
                "Kind",
                Holds::Any(&[ValueType::Text]),
                "\"any\"",
                "What the spot is for; `any` for any of them.",
            ),
            field(
                "range",
                "Range",
                NUMBER,
                "20.0",
                "How far it looks, metres.",
            ),
            field(
                "stay",
                "Stay",
                NUMBER,
                "10.0",
                "Seconds there. 0 is until something else comes up.",
            ),
            field("speed", "Speed", SPEED, "\"walk\"", SPEEDS),
        ],
    },
    Kind {
        id: "take_role",
        title: "Take Role",
        group: Group::Task,
        help: "Takes a role that no other member of its squad has, until its behavior ends. Fails when one has it. `none` gives up its role.",
        line: "{role}",
        fields: &[field(
            "role",
            "Role",
            Holds::Any(&[ValueType::Text]),
            "",
            "Any name: `flanker`, `cover`.",
        )],
    },
    Kind {
        id: "take_target",
        title: "Take Target",
        group: Group::Task,
        help: "Writes into a memory value the nearest enemy its squad knows of that no other member has taken. Fails when there is none.",
        line: "into {into}",
        fields: &[field(
            "into",
            "Into",
            Holds::Any(&[ValueType::Text]),
            "",
            "The name of a memory value that holds an object.",
        )],
    },
    Kind {
        id: "find_spot",
        title: "Find Spot",
        group: Group::Task,
        help: "Walks to the best place of a spot search: the tests of a Spot Search component. Fails when there is none.",
        line: "by {search}, against {of}, {speed}",
        fields: &[
            field(
                "search",
                "Search",
                Holds::Any(&[ValueType::Object, ValueType::Text]),
                "\"own\"",
                "An object with a Spot Search. `own`: the NPC's.",
            ),
            field(
                "of",
                "Target",
                Holds::Any(&[ValueType::Object, ValueType::Position, ValueType::Text]),
                "\"none\"",
                "What the tests of distance and sight are about; `none` for nothing.",
            ),
            field("speed", "Speed", SPEED, "\"run\"", SPEEDS),
        ],
    },
    Kind {
        id: "look_at",
        title: "Look At",
        group: Group::Task,
        help: "Turns to face a place.",
        line: "at {at}",
        fields: &[field("at", "At", PLACE, "", "An object or a position.")],
    },
    Kind {
        id: "wait",
        title: "Wait",
        group: Group::Task,
        help: "Does nothing for a while.",
        line: "{seconds} s, give or take {vary}",
        fields: &[
            field("seconds", "Seconds", NUMBER, "2.0", ""),
            field(
                "vary",
                "Give or take",
                NUMBER,
                "0.0",
                "Seconds more or less, at random.",
            ),
        ],
    },
    Kind {
        id: "play_montage",
        title: "Play Montage",
        group: Group::Task,
        help: "Plays a montage on the character and waits for its end.",
        line: "{montage}",
        fields: &[field("montage", "Montage", Holds::Asset("montage"), "", "")],
    },
    Kind {
        id: "set_value",
        title: "Set Value",
        group: Group::Task,
        help: "Writes a memory value.",
        line: "{value} to {to}",
        fields: &[
            field("value", "Value", Holds::Memory, "", ""),
            field("to", "To", ANYTHING, "", ""),
        ],
    },
    Kind {
        id: "clear_value",
        title: "Clear Value",
        group: Group::Task,
        help: "Forgets a memory value.",
        line: "{value}",
        fields: &[field("value", "Value", Holds::Memory, "", "")],
    },
    Kind {
        id: "send_event",
        title: "Send Event",
        group: Group::Task,
        help: "Raises Behavior Event on the NPC, for its Blueprint.",
        line: "{name}",
        fields: &[field(
            "name",
            "Name",
            Holds::Any(&[ValueType::Text]),
            "",
            "",
        )],
    },
    Kind {
        id: RUN_BEHAVIOR,
        title: "Run Behavior",
        group: Group::Task,
        help: "Runs another behavior, with a memory of its own.",
        line: "{behavior}",
        fields: &[field(
            "behavior",
            "Behavior",
            Holds::Asset("behavior"),
            "",
            "",
        )],
    },
];

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.id == id)
}

/// A new card's settings: every field that has a default.
pub fn defaults(kind: &Kind) -> Value {
    kind.fields
        .iter()
        .filter_map(|field| Some((field.id.to_owned(), field.default_value()?)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// What a value of this type is before anything sets it.
pub fn blank(value_type: ValueType) -> Value {
    match value_type {
        ValueType::Number => json!(0.0),
        ValueType::Integer => json!(0),
        ValueType::YesNo => json!(false),
        ValueType::Text => json!(""),
        ValueType::Object => Value::Null,
        ValueType::Position => json!([0.0, 0.0, 0.0]),
    }
}
