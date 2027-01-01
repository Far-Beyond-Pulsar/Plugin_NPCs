//! Watching one NPC think: what it does, what it remembers and what it
//! decided. The behavior editor and an assistant's tools both ask here, and
//! the editor asks a game it started the same ([`Question`]).

use std::collections::BTreeMap;

use npcs_behavior::document::ValueType;
use npcs_behavior::tree::{Value as Held, What};
use npcs_behavior::why;
use pulsar_scene_model::{Name, SceneWorldExt as _, attachments};
use pulsar_scenedb::{Entity, World};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AiControllerComponent;
use crate::controller::{self, Brain};

/// An NPC with a behavior, and the component that runs it.
#[derive(Clone, Debug, PartialEq)]
pub struct Npc {
    pub instance: Entity,
    pub object: Entity,
    /// Its object's in the level.
    pub id: String,
    pub name: String,
    /// The file it runs; what it would run if it does not yet.
    pub behavior: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Thoughts {
    /// The cards it is in, by their ids in the file, and in words.
    pub cards: Vec<String>,
    pub doing: String,
    /// The goal and actions of each plan it carries out.
    #[serde(default)]
    pub plans: Vec<String>,
    /// What each branch of a running Best Score is worth, by its id.
    #[serde(default)]
    pub scores: Vec<(String, String)>,
    /// The id and name of the card it is held before, at a breakpoint.
    #[serde(default)]
    pub held: Option<(String, String)>,
    /// Its memory: ids, names and what they hold.
    pub memory: Vec<(String, String, String)>,
    /// What deciding cost in the last second: this NPC and the behaviors
    /// ([`crate::costs`]).
    #[serde(default)]
    pub costs: Vec<String>,
    /// What planning cost in the last second: this NPC and each NPC of the
    /// behaviors that planned.
    #[serde(default)]
    pub planning: Vec<String>,
    /// Why it does nothing that comes first.
    pub not_yet: Vec<String>,
    /// Why its Task Networks took no way that comes before the one they took.
    #[serde(default)]
    pub passed_over: Vec<String>,
    /// What it decided since it is looked at ([`look`]): when, by its own
    /// clock, and what.
    pub decided: Vec<(f64, String)>,
    /// Why it does not run.
    pub problem: Option<String>,
    /// How many decisions it has kept in all ([`recorded`]).
    #[serde(default)]
    pub noted: u64,
}

fn name(world: &World, object: Entity) -> String {
    let name = world.get::<Name>(object).map(|name| name.0.clone());
    name.or_else(|| world.stable_id_of(object).map(str::to_owned))
        .unwrap_or_else(|| "an object that is gone".into())
}

fn npc(world: &World, instance: Entity, object: Entity, behavior: String) -> Npc {
    Npc {
        instance,
        object,
        id: world.stable_id_of(object).unwrap_or_default().to_owned(),
        name: name(world, object),
        behavior,
    }
}

/// The components that run a behavior, their objects and the files.
fn minds(world: &World) -> impl Iterator<Item = (Entity, Entity, String)> + '_ {
    let all = attachments::enabled_components::<AiControllerComponent>(world);
    all.map(|(instance, object, controller)| {
        let brain = world.get::<Brain>(instance);
        let runs = brain.as_ref().map_or("", |brain| brain.file());
        let behavior = if runs.is_empty() {
            &controller.behavior_asset
        } else {
            runs
        };
        (instance, object, behavior.replace('\\', "/"))
    })
}

fn by_name(mut npcs: Vec<Npc>) -> Vec<Npc> {
    npcs.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    npcs
}

/// Every NPC with a behavior, by name.
pub fn npcs(world: &World) -> Vec<Npc> {
    let all = minds(world);
    let all = all.map(|(instance, object, file)| npc(world, instance, object, file));
    by_name(all.collect())
}

/// NPCs that run the behavior `file`, by name; `most` of them, for a crowd is
/// no list to choose from.
pub fn who_runs(world: &World, file: &str, most: usize) -> Vec<Npc> {
    let theirs = minds(world).filter(|(.., runs)| runs.eq_ignore_ascii_case(file));
    let theirs = theirs.take(most);
    let theirs = theirs.map(|(instance, object, file)| npc(world, instance, object, file));
    by_name(theirs.collect())
}

/// The component that runs a behavior on the object `id`.
pub fn find(world: &World, id: &str) -> Option<Entity> {
    let object = world.entity_for(id)?;
    let all = attachments::enabled_components_of::<AiControllerComponent>(world, object);
    all.first().map(|&(instance, _)| instance)
}

/// What `instance` thinks now; `None` if it has not begun to.
pub fn thoughts(world: &World, instance: Entity) -> Option<Thoughts> {
    thoughts_after(world, instance, 0)
}

/// [`thoughts`], with only the decisions after the first `noted`.
fn thoughts_after(world: &World, instance: Entity, noted: u64) -> Option<Thoughts> {
    let brain = world.get::<Brain>(instance)?;
    let problem = brain.problem.clone();
    let Some(runner) = &brain.runner else {
        return Some(Thoughts {
            problem,
            ..Thoughts::default()
        });
    };
    let object = |bits: u64| name(world, Entity::from_bits(bits));
    let tree = runner.tree();
    let cards = tree.cards.iter().enumerate();
    let active = cards.filter(|(card, _)| runner.is_active(*card));
    // The step of a Task Network says little without what led to it.
    let active = active.flat_map(|(n, card)| {
        let way = runner.network_way_of(n).into_iter();
        [card.id.clone()].into_iter().chain(way.map(str::to_owned))
    });
    let memory = tree.memory[..tree.own].iter().zip(runner.memory());
    let decided = runner.decisions_after(noted);
    Some(Thoughts {
        noted: runner.noted(),
        cards: active.collect(),
        doing: brain.branch(),
        plans: brain.plans(),
        scores: why::scores(runner),
        held: runner.held().map(|card| {
            let card = &tree.cards[card];
            (card.id.clone(), card.name.clone())
        }),
        costs: controller::cost_lines(world, instance),
        planning: controller::planning_lines(
            world,
            instance,
            (tree.cards.iter()).any(|card| matches!(card.what, What::Plan(_))),
        ),
        memory: memory
            .map(|(slot, value)| {
                let value = why::value(value, &object);
                (slot.id.clone(), slot.name.clone(), value)
            })
            .collect(),
        not_yet: why::not_yet(runner, &object),
        passed_over: Vec::new(),
        decided: decided
            .map(|it| (it.at, why::say(tree, it, &object)))
            .collect(),
        problem,
    })
}

/// What the object `id` thinks now, as [`thoughts`]. What it decides from its
/// next step on is kept for a minute after it was last looked at.
pub fn look(world: &mut World, id: &str) -> Option<Thoughts> {
    let instance = find(world, id)?;
    if !world.get::<Brain>(instance)?.is_looked_at {
        world.get_mut::<Brain>(instance)?.is_looked_at = true;
    }
    looked_at(world, instance)
}

/// [`thoughts`], with what is too dear to find for each NPC that is recorded.
fn looked_at(world: &World, instance: Entity) -> Option<Thoughts> {
    let mut thoughts = thoughts(world, instance)?;
    // It searches again to say so.
    if let Some(runner) = &world.get::<Brain>(instance)?.runner {
        let object = |bits: u64| name(world, Entity::from_bits(bits));
        thoughts.passed_over = why::passed_over(runner, &object);
    }
    Some(thoughts)
}

/// The id and name of up to `most` NPCs that run `file`, each as [`look`]
/// finds it, with the decisions after those `heard` of it by its id.
pub fn recorded(
    world: &mut World,
    file: &str,
    most: usize,
    heard: &BTreeMap<String, u64>,
) -> Vec<(String, String, Thoughts)> {
    who_runs(world, file, most)
        .into_iter()
        .filter_map(|npc| {
            if !world.get::<Brain>(npc.instance)?.is_looked_at {
                world.get_mut::<Brain>(npc.instance)?.is_looked_at = true;
            }
            let noted = heard.get(&npc.id).copied().unwrap_or_default();
            let thoughts = thoughts_after(world, npc.instance, noted)?;
            Some((npc.id, npc.name, thoughts))
        })
        .collect()
}

/// What someone debugging the NPC asks of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Debugging {
    /// The ids of the cards to hold it before.
    pub breakpoints: Vec<String>,
    pub acts: Vec<Act>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Act {
    Continue,
    /// Start the card it is held before, and hold before the next.
    Step,
    /// Write a memory value of its behavior, by id, from text: nothing or
    /// `not set` clears, an object is its id in the level.
    Set {
        value: String,
        text: String,
    },
}

/// The value `text` says, for a memory value of `value_type`.
fn said(world: &World, value_type: ValueType, text: &str) -> Option<Held> {
    let text = text.trim();
    if text.is_empty() || text == "not set" {
        return Some(Held::None);
    }
    match value_type {
        ValueType::Number => text.parse().ok().map(Held::Number),
        ValueType::Integer => text.parse().ok().map(Held::Integer),
        ValueType::YesNo => match text {
            "yes" | "true" => Some(Held::YesNo(true)),
            "no" | "false" => Some(Held::YesNo(false)),
            _ => None,
        },
        ValueType::Text => Some(Held::Text(text.trim_matches('"').into())),
        ValueType::Object => world
            .entity_for(text)
            .map(|object| Held::Object(object.bits())),
        ValueType::Position => {
            let parts = text.split(',').map(|part| part.trim().parse::<f64>());
            let parts: Vec<f64> = parts.collect::<Result<_, _>>().ok()?;
            <[f64; 3]>::try_from(parts).ok().map(Held::Position)
        }
    }
}

/// [`look`], after doing what `asked` says.
pub fn debug(world: &mut World, id: &str, asked: &Debugging) -> Option<Thoughts> {
    let instance = find(world, id)?;
    // Read what is to be written first: finding an object needs the world.
    let writes = writes(world, instance, &asked.acts)?;
    if let Some(mut brain) = world.get_mut::<Brain>(instance) {
        brain.is_looked_at = true;
        if let Some(runner) = &mut brain.runner {
            let cards = runner.tree().cards.iter().enumerate();
            let cards = cards
                .filter(|(_, card)| asked.breakpoints.contains(&card.id))
                .map(|(n, _)| n)
                .collect();
            runner.set_breakpoints(cards);
            for (slot, value) in writes {
                runner.set(slot, value);
            }
            for act in &asked.acts {
                match act {
                    Act::Continue => runner.resume(),
                    Act::Step => runner.step(),
                    Act::Set { .. } => {}
                }
            }
        }
    }
    looked_at(world, instance)
}

/// [`debug`] for a caller that has to know: everything `asked` names is
/// looked up first, and nothing is done unless all of it can be. `debug`
/// passes over what it does not find, as the behavior editor needs: a card
/// with a breakpoint may have been removed since.
pub fn checked_debug(world: &mut World, id: &str, asked: &Debugging) -> Result<Thoughts, String> {
    let not_running = "It runs only while the level is played.";
    let instance = find(world, id).ok_or_else(|| format!("No NPC with id '{id}'."))?;
    let brain = world.get::<Brain>(instance).ok_or(not_running)?;
    let runner = brain.runner.as_ref().ok_or_else(|| {
        let why = brain.problem.clone();
        why.unwrap_or_else(|| not_running.to_owned())
    })?;
    let tree = runner.tree();
    for card in &asked.breakpoints {
        if !tree.cards.iter().any(|it| it.id == *card) {
            let all: Vec<_> = tree.cards.iter().map(|it| it.id.as_str()).collect();
            return Err(format!(
                "No card '{card}'. The cards are: {}",
                all.join(", ")
            ));
        }
    }
    for act in &asked.acts {
        let Act::Set { value, text } = act else {
            continue;
        };
        let slot = tree.memory.iter().find(|slot| slot.id == *value);
        let slot = slot.ok_or_else(|| {
            let own = tree.memory[..tree.own].iter();
            let all: Vec<_> = own.map(|slot| slot.id.as_str()).collect();
            format!("No memory value '{value}'. It has: {}", all.join(", "))
        })?;
        if said(world, slot.value_type, text).is_none() {
            return Err(format!(
                "'{text}' cannot be written to '{value}', which holds {:?}",
                slot.value_type
            ));
        }
    }
    debug(world, id, asked).ok_or_else(|| not_running.to_owned())
}

/// The memory slots `acts` write, and what; nothing for an NPC with no mind.
fn writes(world: &World, instance: Entity, acts: &[Act]) -> Option<Vec<(usize, Held)>> {
    let brain = world.get::<Brain>(instance)?;
    let writes = acts.iter().filter_map(|act| {
        let Act::Set { value, text } = act else {
            return None;
        };
        let memory = &brain.runner.as_ref()?.tree().memory;
        let slot = memory.iter().position(|slot| slot.id == *value)?;
        Some((slot, said(world, memory[slot].value_type, text)?))
    });
    Some(writes.collect())
}

/// The name [`Question`] is asked by, of a game in another process
/// (`engine_backend::services::game_line`).
pub const QUESTION: &str = "npcs.watch";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Question {
    /// Who runs a behavior ([`who_runs`]): the id and the name of each.
    WhoRuns { file: String, most: usize },
    /// What this one thinks, by its id ([`look`]).
    Look(String),
    /// [`recorded`].
    Record {
        file: String,
        most: usize,
        heard: BTreeMap<String, u64>,
    },
    /// [`debug`], by its id.
    Debug { id: String, asked: Debugging },
    /// [`checked_debug`], by its id.
    Checked { id: String, asked: Debugging },
}

/// Answer a [`Question`], as its variant says.
pub fn answer(world: &mut World, question: Value) -> Result<Value, String> {
    let question = serde_json::from_value(question).map_err(|error| error.to_string())?;
    let answer = match question {
        Question::WhoRuns { file, most } => {
            let npcs = who_runs(world, &file, most).into_iter();
            let npcs: Vec<_> = npcs.map(|npc| (npc.id, npc.name)).collect();
            serde_json::to_value(npcs)
        }
        Question::Look(id) => serde_json::to_value(look(world, &id)),
        Question::Record { file, most, heard } => {
            serde_json::to_value(recorded(world, &file, most, &heard))
        }
        Question::Debug { id, asked } => serde_json::to_value(debug(world, &id, &asked)),
        Question::Checked { id, asked } => serde_json::to_value(checked_debug(world, &id, &asked)?),
    };
    answer.map_err(|error| error.to_string())
}
