//! Watching one NPC think: what it does, what it remembers and what it
//! decided. The behavior editor and an assistant's tools both ask here.

use npcs_behavior::why;
use pulsar_scene_model::{Name, SceneWorldExt as _, attachments};
use pulsar_scenedb::{Entity, World};

use crate::AiControllerComponent;
use crate::controller::Brain;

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thoughts {
    /// The cards it is in, by their ids in the file, and in words.
    pub cards: Vec<String>,
    pub doing: String,
    /// Its memory: ids, names and what they hold.
    pub memory: Vec<(String, String, String)>,
    /// Why it does nothing that comes first.
    pub not_yet: Vec<String>,
    /// What it decided since it is watched: when, by its own clock, and what.
    pub decided: Vec<(f64, String)>,
    /// Why it does not run.
    pub problem: Option<String>,
}

fn name(world: &World, object: Entity) -> String {
    let name = world.get::<Name>(object).map(|name| name.0.clone());
    name.or_else(|| world.stable_id_of(object).map(str::to_owned))
        .unwrap_or_else(|| "an object that is gone".into())
}

/// Every NPC with a behavior, by name.
pub fn npcs(world: &World) -> Vec<Npc> {
    let all = attachments::enabled_components::<AiControllerComponent>(world);
    let all = all.map(|(instance, object, controller)| {
        let brain = world.get::<Brain>(instance);
        let runs = brain.as_ref().map_or("", |brain| brain.file());
        let behavior = if runs.is_empty() {
            &controller.behavior_asset
        } else {
            runs
        };
        Npc {
            instance,
            object,
            id: world.stable_id_of(object).unwrap_or_default().to_owned(),
            name: name(world, object),
            behavior: behavior.replace('\\', "/"),
        }
    });
    let mut all: Vec<Npc> = all.collect();
    all.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    all
}

/// The component that runs a behavior on the object `id`.
pub fn find(world: &World, id: &str) -> Option<Entity> {
    let object = world.entity_for(id)?;
    let all = attachments::enabled_components_of::<AiControllerComponent>(world, object);
    all.first().map(|&(instance, _)| instance)
}

/// Whether the decisions of `instance` are kept.
pub fn is_on(world: &World, instance: Entity) -> bool {
    world
        .get::<Brain>(instance)
        .is_none_or(|brain| brain.is_watched)
}

/// Keep the decisions of `instance` from its next step on, or stop.
pub fn set(world: &mut World, instance: Entity, on: bool) {
    if let Some(mut brain) = world.get_mut::<Brain>(instance) {
        brain.is_watched = on;
    }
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
