//! What an assistant can do with NPCs: read and write behaviors, ask an NPC
//! what it does and why, and try a way across the navmesh.

use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use engine_fs::project_path::{Access, in_project};
use glam::DVec3;
use npcs_behavior::document::{Behavior, EXTENSION, SENSES};
use npcs_behavior::kinds::{self, Group, Holds};
use npcs_behavior::{edit, task_edit, tree, why};
use npcs_component::watch::{Question, Thoughts};
use npcs_component::{navigation, watch};
use serde_json::{Value, json};
use tool_registry::ToolContext;
use tool_registry_macros::tool;
use ui_level_editor::ai_tools::open_scene;

use crate::behavior::{editor, graphs};

mod debug_tools;
mod task_tools;

/// Where the `#[tool]` macro lists the tools of this file.
pub const AI_TOOL_NAMESPACE: &str = module_path!();

/// List the open level's NPCs: their ids, the behavior each runs, and what
/// each does now. While the level is not being played, none does anything.
/// With `behavior`, only those that run it, and then also those of the games
/// running in processes of their own that were started from the editor.
///
/// # Arguments
/// * `behavior` - A behavior file in the project, ending in ".behavior".
#[tool(category = "level_editor", effect = "read_only")]
pub fn npc_list(ctx: &ToolContext, behavior: Option<String>) -> Result<Value> {
    let own = behavior.map(|path| file(&path)).transpose()?;
    let own = own.map(|(own, _)| own);
    let state = open_scene(ctx)?;
    let mut rows: Vec<Value> = {
        let state = state.read();
        let world = state.scene.world();
        let npcs = match &own {
            Some(file) => watch::who_runs(&world, file, debug_tools::MOST_NPCS),
            None => watch::npcs(&world),
        };
        let rows = npcs.into_iter().map(|npc| {
            let thoughts = watch::thoughts(&world, npc.instance);
            json!({
                "id": npc.id,
                "name": npc.name,
                "behavior": npc.behavior,
                "doing": thoughts.as_ref().map(|it| &it.doing),
                "problem": thoughts.as_ref().and_then(|it| it.problem.as_ref()),
            })
        });
        rows.collect()
    };
    // The level is not locked while a game is asked.
    let mut capped = own.is_some() && rows.len() >= debug_tools::MOST_NPCS;
    let mut silent = Vec::new();
    if let Some(file) = &own {
        capped |= debug_tools::add_from_games(file, &mut rows, &mut silent);
    }
    let mut answer = json!({ "count": rows.len(), "npcs": rows });
    if capped {
        answer["more"] = json!("There are more: 200 are listed of the level and of each game.");
    }
    if !silent.is_empty() {
        answer["games_not_answering"] = json!(silent);
    }
    Ok(answer)
}

/// Ask an NPC what it does and why: the branch it is in, what it remembers,
/// why it does nothing that comes first in its tree, and what it decided. The
/// level has to be playing. Decisions are kept for a minute after each call, so
/// call it again within one to see how it got there.
///
/// # Arguments
/// * `id` - The NPC's object id, from npc_list.
/// * `game` - For an NPC of a running game, the game's number from npc_list.
// It marks the NPC as looked at, so that its decisions are kept.
#[tool(category = "level_editor", effect = "writes")]
pub fn npc_why(ctx: &ToolContext, id: String, game: Option<i64>) -> Result<Value> {
    if let Some(game) = game {
        let game = debug_tools::game_id(game)?;
        let thoughts: Option<Thoughts> = debug_tools::ask(game, &Question::Look(id.clone()))?;
        let thoughts = thoughts.ok_or_else(|| {
            anyhow!("The game has no NPC with id '{id}' that runs. Use npc_list with behavior.")
        })?;
        return Ok(said(&thoughts));
    }
    let state = open_scene(ctx)?;
    let state = state.read();
    let mut world = state.scene.world_mut();
    watch::find(&world, &id)
        .ok_or_else(|| anyhow!("No NPC with id '{id}'. Use npc_list to find ids."))?;
    let thoughts = watch::look(&mut world, &id)
        .ok_or_else(|| anyhow!("It runs only while the level is played."))?;
    Ok(said(&thoughts))
}

/// What an NPC thinks, as npc_why and npc_debug answer it.
fn said(thoughts: &Thoughts) -> Value {
    let decided = thoughts.decided.iter();
    let decided = decided.map(|(at, what)| json!({ "seconds": at, "what": what }));
    let memory = thoughts.memory.iter();
    let memory = memory.map(|(_, name, value)| (name.clone(), json!(value)));
    let held = thoughts.held.as_ref();
    json!({
        "held_before": held.map(|(id, name)| json!({ "card": id, "name": name })),
        "doing": thoughts.doing,
        "plans": thoughts.plans,
        "planning": thoughts.planning,
        "cards": thoughts.cards,
        "memory": memory.collect::<serde_json::Map<_, _>>(),
        "not_yet": thoughts.not_yet,
        "passed_over": thoughts.passed_over,
        "decided": decided.collect::<Vec<_>>(),
        "problem": thoughts.problem,
    })
}

/// Find the way an NPC would walk across the open level's navmesh.
///
/// # Arguments
/// * `from` - Start `[x, y, z]` in metres, on or near the ground.
/// * `to` - End `[x, y, z]` in metres.
/// * `body` - The body that walks, by its name in the project's navigation
///   types. Default: the first.
// It only reads, and declares a write all the same: a read would run in the
// chat panel without asking, and it has always asked.
#[tool(category = "level_editor", effect = "writes")]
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
    // Where it really is: a link in the project may lead out of it.
    let root = Path::new(&root);
    in_project(root, Path::new(&own), Access::Read)?;
    // Spelled as the editor spells it, to find the tab that has it open.
    let full = root.join(&own);
    Ok((own, full))
}

/// Refuse a file that may not be written, as the behaviors that come with the
/// plugin may not.
fn writable(own: &str) -> Result<()> {
    let root = engine_state::get_project_path().ok_or_else(|| anyhow!("No project is open"))?;
    in_project(Path::new(&root), Path::new(own), Access::Write).map_err(|why| {
        anyhow!("{why}; nothing was written. Copy it into the project and change the copy")
    })?;
    Ok(())
}

/// What stands for the text a caller read, as `asset_content_read` names it.
fn revision_of(text: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Whether `full` still holds what the caller read. A file that is not there
/// yet takes no revision.
fn as_read(full: &Path, seen: Option<&str>) -> Result<(), String> {
    let held = match engine_fs::virtual_fs::read_to_string(full) {
        Ok(text) => Some(revision_of(&text)),
        Err(why) => match engine_fs::virtual_fs::exists(full) {
            Ok(false) => None,
            _ => return Err(why.to_string()),
        },
    };
    match (held, seen) {
        (None, None) => Ok(()),
        (Some(held), Some(seen)) if held == seen => Ok(()),
        (Some(_), None) => Err(
            "the file is there already; nothing was written. Read it with \
            behavior_read and pass its revision"
                .to_owned(),
        ),
        (_, Some(seen)) => Err(format!(
            "the file changed since revision {seen}; nothing was written. Read it again"
        )),
    }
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
// It only reads, and declares a write all the same: a read would run in the
// chat panel without asking, and it has always asked.
#[tool(category = "level_editor", effect = "writes")]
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
    // Not in the table: its settings are the parameters of the task it names.
    let custom = json!({
        "kind": kinds::GRAPH,
        "has_children": false,
        "help": "Runs a custom task of this behavior, one of file.tasks of kind task.",
        "settings": [],
        "task": "the task's id (required), or file.behavior#id for a task of another behavior",
        "params": "by the task's parameter id: the value itself, or {\"memory\": \"<memory id>\"}; \
            one left out takes the parameter's default",
    });
    Ok(json!({
        "cards": cards.chain([custom]).collect::<Vec<_>>(),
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
            "tasks": "custom tasks and conditions: [{ id, name, kind: task | condition, \
                params?: [{ id, name, type, default? }], variables?: [the same], graph }]. Leave \
                graph out of a new one; keep an existing one as it is and change it with \
                behavior_task_edit",
        },
    }))
}

/// Read a behavior file, with what is wrong with it and the revision to pass
/// to behavior_write.
///
/// # Arguments
/// * `path` - The file in the project, such as "plugins/NPCs/behaviors/Guard.behavior".
#[tool(category = "level_editor", effect = "read_only")]
pub fn behavior_read(path: String) -> Result<Value> {
    let (own, full) = file(&path)?;
    let text =
        engine_fs::virtual_fs::read_to_string(&full).map_err(|why| anyhow!("{own}: {why}"))?;
    let revision = revision_of(&text);
    // A file that cannot be read as a behavior can still be written over.
    let behavior =
        Behavior::load(&text).map_err(|why| anyhow!("{own}: {why} (revision {revision})"))?;
    let (problems, runs) = check(&own, &behavior);
    let outline = edit::outline(&behavior).into_iter().map(|(id, depth)| {
        let node = &behavior.nodes[id];
        let title = edit::title(&behavior, node);
        let lines = edit::lines(&behavior, id).join("; ");
        format!("{}{id}: {title} ({lines})", "  ".repeat(depth))
    });
    Ok(json!({
        "path": own,
        "revision": revision,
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
// It only reads, and declares a write all the same: a read would run in the
// chat panel without asking, and it has always asked.
#[tool(category = "level_editor", effect = "writes")]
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
/// its undo history. Refused, with nothing written, when the file has changed
/// since `revision`.
///
/// # Arguments
/// * `path` - The file in the project; ends in ".behavior".
/// * `behavior` - The whole file, laid out as behavior_format says.
/// * `revision` - The revision behavior_read or the last behavior_write gave
///   for the file. Leave it out only for a file that is not there yet.
#[tool(category = "level_editor", effect = "destructive")]
pub fn behavior_write(path: String, behavior: Value, revision: Option<String>) -> Result<Value> {
    let (own, full) = file(&path)?;
    writable(&own)?;
    let mut behavior = Behavior::load(&behavior.to_string())?;
    // As the editor does after an edit of a task: its graph's pins follow its
    // parameters and variables, and a task without one gets a blank one.
    for task in &mut behavior.tasks {
        // One that cannot be read stays as it is, for `check` to report.
        if let Ok(graph) = task_edit::open(task) {
            task.graph = task_edit::saved(&graph);
        }
    }
    let (problems, runs) = check(&own, &behavior);
    if !runs {
        return Ok(json!({ "written": false, "problems": problems }));
    }
    let written = revision_of(&behavior.save());
    if editor::is_open(&full) {
        let full = full.clone();
        ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
            // Here, so that no save in the editor comes between.
            as_read(&full, revision.as_deref())?;
            editor::replace(&full, behavior, cx)
        })
        .and_then(|done| done)
        .map_err(|why| anyhow!("{own}: {why}"))?;
    } else {
        as_read(&full, revision.as_deref()).map_err(|why| anyhow!("{own}: {why}"))?;
        if let Some(folder) = full.parent() {
            engine_fs::virtual_fs::create_dir_all(folder)?;
        }
        engine_fs::virtual_fs::save_file(&full, behavior.save().as_bytes())?;
    }
    Ok(json!({ "written": true, "path": own, "revision": written, "problems": problems }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_lists_the_card_that_runs_a_custom_task() {
        let format = behavior_format().unwrap();
        let cards = format["cards"].as_array().unwrap();
        let card = cards.iter().find(|card| card["kind"] == kinds::GRAPH);
        let card = card.expect("the custom-task card");
        assert!(card["task"].is_string() && card["params"].is_string());

        // A card written as listed is one the interpreter knows.
        let behavior = json!({
            "version": npcs_behavior::document::VERSION,
            "root": "a",
            "nodes": { "a": { "kind": kinds::GRAPH, "task": "t" } },
            "tasks": [{ "id": "t", "name": "Greet", "kind": "task" }],
        });
        let behavior = Behavior::load(&behavior.to_string()).unwrap();
        let (_, problems) = tree::build("a.behavior", &behavior, &|_| None);
        assert!(
            problems.iter().all(|problem| problem.harmless),
            "{:?}",
            problems.iter().map(|it| &it.message).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_write_names_what_was_read() {
        let full = std::env::temp_dir().join(format!(
            "pulsar-npcs-revision-{}.{EXTENSION}",
            std::process::id()
        ));
        let _ = engine_fs::virtual_fs::delete_path(&full);
        let write = |text: &str| {
            engine_fs::virtual_fs::write_file_atomically(&full, text.as_bytes()).unwrap();
        };

        // A new file needs no revision, and one for a missing file is stale.
        assert_eq!(as_read(&full, None), Ok(()));
        assert!(as_read(&full, Some(&revision_of("one"))).is_err());

        write("one");
        let seen = revision_of("one");
        assert_eq!(as_read(&full, Some(&seen)), Ok(()));
        assert!(as_read(&full, None).is_err());

        write("two");
        let refused = as_read(&full, Some(&seen)).unwrap_err();
        assert!(refused.contains(&seen), "{refused}");

        engine_fs::virtual_fs::delete_path(&full).unwrap();
    }
}
