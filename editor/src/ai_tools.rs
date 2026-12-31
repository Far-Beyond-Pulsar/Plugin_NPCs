//! What an assistant can do with NPCs: read and write behaviors, ask an NPC
//! what it does and why, and try a way across the navmesh.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use glam::DVec3;
use npcs_behavior::document::{Behavior, EXTENSION, SENSES};
use npcs_behavior::kinds::{self, Group, Holds};
use npcs_behavior::{edit, tree, why};
use npcs_component::{navigation, watch};
use serde_json::{Value, json};
use tool_registry::ToolContext;
use tool_registry_macros::tool;
use ui_level_editor::ai_tools::open_scene;

use crate::behavior::{editor, graphs};

/// Where the `#[tool]` macro lists the tools of this file.
pub const AI_TOOL_NAMESPACE: &str = module_path!();

/// List the open level's NPCs: their ids, the behavior each runs, and what
/// each does now. While the level is not being played, none does anything.
#[tool(category = "level_editor", effect = "read_only")]
pub fn npc_list(ctx: &ToolContext) -> Result<Value> {
    let state = open_scene(ctx)?;
    let state = state.read();
    let world = state.scene.world();
    let rows = watch::npcs(&world).into_iter().map(|npc| {
        let thoughts = watch::thoughts(&world, npc.instance);
        json!({
            "id": npc.id,
            "name": npc.name,
            "behavior": npc.behavior,
            "doing": thoughts.as_ref().map(|it| &it.doing),
            "problem": thoughts.as_ref().and_then(|it| it.problem.as_ref()),
        })
    });
    let rows: Vec<Value> = rows.collect();
    Ok(json!({ "count": rows.len(), "npcs": rows }))
}

/// Ask an NPC what it does and why: the branch it is in, what it remembers,
/// why it does nothing that comes first in its tree, and what it decided. The
/// level has to be playing. Decisions are kept for a minute after each call, so
/// call it again within one to see how it got there.
///
/// # Arguments
/// * `id` - The NPC's object id, from npc_list.
#[tool(category = "level_editor", effect = "read_only")]
pub fn npc_why(ctx: &ToolContext, id: String) -> Result<Value> {
    let state = open_scene(ctx)?;
    let state = state.read();
    let mut world = state.scene.world_mut();
    watch::find(&world, &id)
        .ok_or_else(|| anyhow!("No NPC with id '{id}'. Use npc_list to find ids."))?;
    let thoughts = watch::look(&mut world, &id)
        .ok_or_else(|| anyhow!("It runs only while the level is played."))?;
    let decided = thoughts.decided.iter();
    let decided = decided.map(|(at, what)| json!({ "seconds": at, "what": what }));
    let memory = thoughts.memory.iter();
    let memory = memory.map(|(_, name, value)| (name.clone(), json!(value)));
    Ok(json!({
        "doing": thoughts.doing,
        "plans": thoughts.plans,
        "planning": thoughts.planning,
        "cards": thoughts.cards,
        "memory": memory.collect::<serde_json::Map<_, _>>(),
        "not_yet": thoughts.not_yet,
        "passed_over": thoughts.passed_over,
        "decided": decided.collect::<Vec<_>>(),
        "problem": thoughts.problem,
    }))
}

/// Find the way an NPC would walk across the open level's navmesh.
///
/// # Arguments
/// * `from` - Start `[x, y, z]` in metres, on or near the ground.
/// * `to` - End `[x, y, z]` in metres.
/// * `body` - The body that walks, by its name in the project's navigation
///   types. Default: the first.
#[tool(category = "level_editor", effect = "read_only")]
pub fn nav_test_path(
    ctx: &ToolContext,
    from: [f64; 3],
    to: [f64; 3],
    body: Option<String>,
) -> Result<Value> {
    let state = open_scene(ctx)?;
    let navigation = navigation::of(&state.read().scene.world()).ok_or_else(|| {
        anyhow!("The level has no navmesh. Add an object with a NavmeshComponent.")
    })?;
    let navigation = navigation.read();
    let body = body.unwrap_or_default();
    if navigation.body(&body).is_none() {
        let names: Vec<_> = {
            let own = navigation.bodies.iter();
            let own = own.filter(|body| body.planet().is_none());
            own.map(|body| &*body.name).collect()
        };
        bail!("No body '{body}'. The level has: {}", names.join(", "));
    }
    let settling = navigation.is_settling();
    Ok(
        match navigation.route(&body, DVec3::from(from), DVec3::from(to)) {
            Ok(route) => json!({
                "reaches": !route.partial,
                "length_m": route.length,
                "points": route.points.iter().map(|at| at.point.to_array()).collect::<Vec<_>>(),
                "still_building": settling,
            }),
            Err(problem) => json!({
                "reaches": false,
                "problem": problem.to_string(),
                "still_building": settling,
            }),
        },
    )
}

/// A file of the project, as the behavior tools take one.
fn file(path: &str) -> Result<(String, PathBuf)> {
    let own = path.replace('\\', "/");
    let inside = Path::new(&own)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if !inside || !own.ends_with(&format!(".{EXTENSION}")) {
        bail!("'{path}' is not a path in the project that ends in .{EXTENSION}");
    }
    let root = engine_state::get_project_path().ok_or_else(|| anyhow!("No project is open"))?;
    let full = Path::new(&root).join(&own);
    Ok((own, full))
}

/// What is wrong with `behavior`, and whether it runs all the same.
fn check(own: &str, behavior: &Behavior) -> (Vec<Value>, bool) {
    let open = |other: &str| editor::load(&file(other).ok()?.1).ok();
    let (_, problems) = tree::build(own, behavior, &open);
    let graphs = graphs::check(own, behavior);
    let failed = npcs_behavior::cases::run(own, behavior, &open).err();
    let failed = failed.filter(|_| problems.iter().all(|problem| problem.harmless));
    let runs = graphs.is_empty() && problems.iter().all(|problem| problem.harmless);
    let said = problems.iter().map(|problem| {
        json!({ "card": problem.node, "problem": problem.message, "runs_anyway": problem.harmless })
    });
    let graphs = graphs
        .iter()
        .map(|problem| json!({ "problem": problem.message, "runs_anyway": false }));
    let failed = failed
        .into_iter()
        .flatten()
        .map(|problem| json!({ "problem": problem, "runs_anyway": true }));
    (said.chain(graphs).chain(failed).collect(), runs)
}

/// The cards a behavior can be made of, with the settings of each, and how
/// the file is laid out. Read this before writing a behavior.
#[tool(category = "level_editor", effect = "read_only")]
pub fn behavior_format() -> Result<Value> {
    let cards = kinds::KINDS.iter().map(|kind| {
        let fields = kind.fields.iter().map(|field| {
            let holds = match field.holds {
                Holds::Any(types) => json!({ "one_of_types": types }),
                Holds::Choice(choices) => json!({ "one_of": choices }),
                Holds::Memory => json!("the id of a memory value to write"),
                Holds::Asset(ending) => json!(format!("a project file ending in {ending}")),
            };
            let default = field.default_value();
            json!({ "id": field.id, "holds": holds, "default": default, "help": field.help })
        });
        json!({
            "kind": kind.id,
            "has_children": kind.group == Group::Order,
            "help": kind.help,
            "settings": fields.collect::<Vec<_>>(),
        })
    });
    Ok(json!({
        "cards": cards.collect::<Vec<_>>(),
        "file": {
            "version": npcs_behavior::document::VERSION,
            "root": "the id of the first card",
            "nodes": "cards by id: { kind, name?, children?: [ids, tried from the first], settings?, \
                conditions?, limits? }",
            "plan": "a card of kind plan has goals: [{ id, name, priority?: a setting, when?: [conditions], \
                wants: [conditions] }] and task cards as children. Each child has action: { cost?: 1 or more, \
                near?: { value: <object or position memory id>, per_metre?: 0.1 }, effects: [{ value: \
                <memory id>, do: set | clear | fill, to?, as: written | expected | hoped, within?: s, \
                keep?: memory | plan }] }. Its conditions are what the action needs",
            "network": "a card of kind network has Tasks (kind compound, with task_params?) as children, \
                the first where planning starts. A Task's children are methods (kind method, with conditions), \
                tried from the first. A method's children are steps: task cards with conditions and \
                action: { effects } (do may also be add, with a whole number), or a card of kind use with \
                of: <Task id, or file.behavior#id> and params: by task parameter id",
            "cases": "tests: [{ id, name?, values?: { <memory id>: value }, cards?: [ids of the cards \
                expected to run], plan?: [ids of the planned actions] }]",
            "score": "a child of a card of kind best_score has score: { value: <a setting>, curve?: \
                [[value, score], ...] }. The highest runs",
            "settings": "by field id: the value itself, or {\"memory\": \"<memory id>\"}",
            "conditions": "all have to hold for the card to run: { value: <memory id>, \
                is: set | not_set | equal | not_equal | more | less, than?: <a setting>, \
                on_change?: stop | take_over | both }. take_over makes the card interrupt what comes \
                after it as soon as its conditions hold; stop makes it end when they no longer do",
            "limits": "{ cooldown?: s, time_limit?: s, repeat?: times (0 for ever), invert?, ignore_failure? }",
            "memory": "what the NPC knows: [{ id, name, type: number | integer | yes_no | text | object | \
                position, default?, per_npc?: set on each NPC in the level, from_outside?: the level or a \
                script sets it, filled_by?: { sense, class?: for \
                nearest, the component to look for, within?: m } }]",
            "senses": SENSES,
            "tasks": "Blueprint graphs of this behavior; keep them as they are",
        },
    }))
}

/// Read a behavior file, with what is wrong with it.
///
/// # Arguments
/// * `path` - The file in the project, such as "plugins/NPCs/behaviors/Guard.behavior".
#[tool(category = "level_editor", effect = "read_only")]
pub fn behavior_read(path: String) -> Result<Value> {
    let (own, full) = file(&path)?;
    let behavior = editor::load(&full).map_err(|why| anyhow!("{own}: {why}"))?;
    let (problems, runs) = check(&own, &behavior);
    let outline = edit::outline(&behavior).into_iter().map(|(id, depth)| {
        let node = &behavior.nodes[id];
        let title = edit::title(&behavior, node);
        let lines = edit::lines(&behavior, id).join("; ");
        format!("{}{id}: {title} ({lines})", "  ".repeat(depth))
    });
    Ok(json!({
        "path": own,
        "runs": runs,
        "problems": problems,
        "outline": outline.collect::<Vec<_>>(),
        "behavior": behavior,
    }))
}

/// Plan from values you give, as the editor's Try it does, without playing
/// the level: what each goal of each Plan card comes to, and the plan of each
/// Task Network with every way it tried and what stopped it.
///
/// # Arguments
/// * `path` - The behavior file in the project.
/// * `values` - Memory values by id in place of their defaults. An object is
///   any number.
/// * `metres` - Metres to the object or position a memory value holds, by id,
///   for actions that get dearer with the way.
#[tool(category = "level_editor", effect = "read_only")]
pub fn npc_plan_try(path: String, values: Option<Value>, metres: Option<Value>) -> Result<Value> {
    let (own, full) = file(&path)?;
    let behavior = editor::load(&full).map_err(|why| anyhow!("{own}: {why}"))?;
    let open = |other: &str| editor::load(&file(other).ok()?.1).ok();
    let (tree, problems) = tree::build(&own, &behavior, &open);
    let Some(tree) = tree else {
        let problems: Vec<_> = problems.iter().map(|problem| &problem.message).collect();
        return Ok(json!({ "problems": problems }));
    };
    let slot = |id: &str| {
        let found = tree.memory.iter().position(|slot| slot.id == id);
        found.ok_or_else(|| anyhow!("No memory value '{id}'"))
    };
    let mut memory: Vec<_> = tree
        .memory
        .iter()
        .map(|slot| slot.default.clone())
        .collect();
    for (id, value) in values.iter().flat_map(Value::as_object).flatten() {
        let n = slot(id)?;
        memory[n] = tree::Value::read(tree.memory[n].value_type, value);
    }
    let mut far = std::collections::BTreeMap::new();
    for (id, value) in metres.iter().flat_map(Value::as_object).flatten() {
        let value = value.as_f64();
        far.insert(
            slot(id)?,
            value.ok_or_else(|| anyhow!("Metres are a number"))?,
        );
    }
    let cards = tree.cards.iter().enumerate();
    let plans = cards.filter_map(|(card, it)| {
        let plan = match &it.what {
            tree::What::Plan(plan) => plan,
            tree::What::Network { spec, .. } => return Some(network(&tree, card, spec, &memory)),
            _ => return None,
        };
        let goals = plan.try_it(&memory, &far).into_iter().map(|tried| {
            let goal = &plan.goals[tried.goal].name;
            match tried.outcome {
                tree::Outcome::DoesNotApply => json!({ "goal": goal, "applies": false }),
                tree::Outcome::Holds => json!({ "goal": goal, "holds_already": true }),
                tree::Outcome::Plan { cards, cost } => {
                    let way: Vec<_> = cards.iter().map(|&card| &tree.cards[card].id).collect();
                    json!({ "goal": goal, "plan": way, "cost": cost })
                }
                tree::Outcome::NoPlan(found) => {
                    let said = why::no_plan(&tree, card, found, &|bits| bits.to_string());
                    json!({ "goal": goal, "no_plan": said })
                }
            }
        });
        Some(json!({ "card": it.id, "goals": goals.collect::<Vec<_>>() }))
    });
    Ok(json!({ "cards": plans.collect::<Vec<_>>() }))
}

/// What a Task Network comes to from `memory`.
fn network(
    tree: &tree::Tree,
    card: usize,
    spec: &tree::NetworkSpec,
    memory: &[tree::Value],
) -> Value {
    let (found, tried) = spec.trace(memory, Default::default());
    let ways = why::ways(tree, spec, &tried, &|bits| bits.to_string());
    let ways = ways.into_iter().map(|way| {
        json!({ "task": way.task, "method": way.method, "card": way.card, "stopped": way.stopped })
    });
    let ways: Vec<_> = ways.collect();
    let id = &tree.cards[card].id;
    match found {
        Ok(way) => {
            let steps = way.steps.iter().map(|&n| &spec.steps[usize::from(n)].card);
            json!({ "card": id, "plan": steps.collect::<Vec<_>>(), "ways": ways })
        }
        Err(found) => json!({ "card": id, "no_plan": why::no_way(found), "ways": ways }),
    }
}

/// Write a behavior file, new or in place of what it holds. Nothing is written
/// if it could not run; the answer then says why. An NPC that runs it goes on
/// with the new one at once. If it is open in the editor this is one step of
/// its undo history.
///
/// # Arguments
/// * `path` - The file in the project; ends in ".behavior".
/// * `behavior` - The whole file, laid out as behavior_format says.
#[tool(category = "level_editor")]
pub fn behavior_write(path: String, behavior: Value) -> Result<Value> {
    let (own, full) = file(&path)?;
    let behavior = Behavior::load(&behavior.to_string())?;
    let (problems, runs) = check(&own, &behavior);
    if !runs {
        return Ok(json!({ "written": false, "problems": problems }));
    }
    if editor::is_open(&full) {
        let (full, behavior) = (full.clone(), behavior.clone());
        ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
            editor::replace(&full, behavior, cx)
        })
        .and_then(|done| done)
        .map_err(|why| anyhow!("{own}: {why}"))?;
    } else {
        if let Some(folder) = full.parent() {
            engine_fs::virtual_fs::create_dir_all(folder)?;
        }
        engine_fs::virtual_fs::write_file_atomically(&full, behavior.save().as_bytes())?;
    }
    Ok(json!({ "written": true, "path": own, "problems": problems }))
}

#[cfg(test)]
mod tests {
    use tool_registry::{PluginToolRegistry, ToolEffect};

    /// The names say too little for a client to tell which calls only read.
    #[test]
    fn every_tool_but_the_one_that_writes_says_that_it_reads() {
        let tools = PluginToolRegistry::from_namespace(super::AI_TOOL_NAMESPACE);
        assert_eq!(tools.len(), 7);
        for tool in tools.tools() {
            let reads = tool.effect() == Some(ToolEffect::ReadOnly);
            assert_eq!(reads, tool.name() != "behavior_write", "{}", tool.name());
        }
    }
}
