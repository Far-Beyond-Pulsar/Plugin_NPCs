//! Watching one NPC think: what it does, what it remembers and what it
//! decided. The behavior editor and an assistant's tools both ask here, and
//! the editor asks a game it started the same ([`Question`]).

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
    /// Its memory: ids, names and what they hold.
    pub memory: Vec<(String, String, String)>,
    /// What deciding cost in the last second: this NPC and the behaviors
    /// ([`crate::costs`]).
    #[serde(default)]
    pub costs: Vec<String>,
    /// Why it does nothing that comes first.
    pub not_yet: Vec<String>,
    /// What it decided since it is looked at ([`look`]): when, by its own
    /// clock, and what.
    pub decided: Vec<(f64, String)>,
    /// Why it does not run.
    pub problem: Option<String>,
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
    let memory = tree.memory[..tree.own].iter().zip(runner.memory());
    let decided = runner.decisions();
    Some(Thoughts {
        cards: active.map(|(_, card)| card.id.clone()).collect(),
        doing: brain.branch(),
        plans: brain.plans(),
        costs: controller::cost_lines(world, instance),
        memory: memory
            .map(|(slot, value)| {
                let value = why::value(value, &object);
                (slot.id.clone(), slot.name.clone(), value)
            })
            .collect(),
        not_yet: why::not_yet(runner, &object),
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
    thoughts(world, instance)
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
    };
    answer.map_err(|error| error.to_string())
}
