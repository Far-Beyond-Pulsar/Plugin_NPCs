//! Running a behavior on an NPC.
//!
//! [`think`] is called in the game's script phase, once a frame. It finds on all
//! cores the NPCs to whom something happened; for those it tells the tree what
//! ended, lets it decide and starts the tasks it chose. What the tasks do is in [`crate::tasks`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use engine_backend::scene::game_hooks::ScriptHost;
use engine_class_derive::{engine_class, world_component};
use glam::{DVec3, Vec3};
use npcs_behavior::document::ValueType;
use npcs_behavior::runner::Runner;
use npcs_behavior::tree::{Tree, Value};
use parking_lot::Mutex;
use pulsar_class::replication::has_authority;
use pulsar_events::gamma::{EventDescriptor, FieldType};
use pulsar_reflection::{ReflectError, ReflectResult};
use pulsar_scene_model::attachments::ComponentOwner;
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::ComponentEventRegistration;
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::agent::{is_own, show_to_players};
use crate::behaviors::{Behaviors, Outcome};
use crate::budget::Part;
use crate::senses;
use crate::tasks::{self, Game, Tasks};

pub const AI_CONTROLLER_CLASS_NAME: &str = "AiControllerComponent";

/// How many decide between two looks at the clock.
const AT_LEAST: usize = 16;
/// How many are asked in one go whether they have something to decide.
const TOGETHER: usize = 256;
/// Every NPC is looked over once in this many of its turns: its components may have
/// changed.
const LOOKED_OVER: u64 = 32;
/// Of more NPCs than this, each is asked in one of [`TURNS`] frames.
const FEW: usize = 1000;
const TURNS: usize = 3;

pulsar_world_registry::asset_path_type! {
    /// A behavior file.
    pub BehaviorPath, empty = "No behavior", extensions = ["behavior"]
}

/// Memory values of one NPC that differ from its behavior's, by name. An
/// object is its id in the level.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MemoryValues(pub BTreeMap<String, Json>);

fn write_values(values: &MemoryValues) -> ReflectResult<Json> {
    serde_json::to_value(values)
        .map_err(|error| ReflectError::SerializationFailed(error.to_string()))
}

fn read_values(json: Json) -> ReflectResult<MemoryValues> {
    if json.is_null() {
        return Ok(MemoryValues::default());
    }
    serde_json::from_value(json)
        .map_err(|error| ReflectError::DeserializationFailed(error.to_string()))
}

#[pulsar_reflection::pulsar_type(serialize_json_with = write_values, deserialize_json_with = read_values)]
#[allow(dead_code)]
type RegisteredMemoryValues = MemoryValues;

/// Runs a behavior on its object: it decides what the NPC does, and the
/// agent beside it walks.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct AiControllerComponent {
    #[property]
    pub behavior_asset: BehaviorPath,
    /// Begins with the game. Otherwise a script begins it.
    #[property]
    pub starts_by_itself: bool,
    /// This NPC's own memory values, for those its behavior sets on each NPC.
    #[property]
    pub values: MemoryValues,
    /// Where it was when its behavior began, once it has: its patrol stays
    /// there when a saved game is loaded or another server has the NPC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub began_at: Option<[f64; 16]>,
}

impl Default for AiControllerComponent {
    fn default() -> Self {
        Self {
            behavior_asset: BehaviorPath::default(),
            starts_by_itself: true,
            values: MemoryValues::default(),
            began_at: None,
        }
    }
}

#[world_component]
impl AiControllerComponent {}

#[pulsar_scenedb::component_methods]
impl AiControllerComponent {
    /// Run another behavior from its beginning.
    #[world_method(category = "NPCs")]
    fn run_behavior(world: &mut World, entity: Entity, behavior: String) -> Result<(), String> {
        with_brain(world, entity, |brain| {
            (brain.asked, brain.wanted) = (true, Some(behavior))
        })
    }

    /// Begin, or begin again, the behavior it has.
    #[world_method(category = "NPCs")]
    fn start_behavior(world: &mut World, entity: Entity) -> Result<(), String> {
        with_brain(world, entity, |brain| {
            (brain.asked, brain.again) = (true, true)
        })
    }

    /// Stop deciding. What it is doing stops too.
    #[world_method(category = "NPCs")]
    fn stop_behavior(world: &mut World, entity: Entity) -> Result<(), String> {
        with_brain(world, entity, |brain| brain.asked = false)
    }

    #[world_method(category = "NPCs|Memory")]
    fn set_number(
        world: &mut World,
        entity: Entity,
        name: String,
        value: f64,
    ) -> Result<(), String> {
        remember(world, entity, name, Value::Number(value))
    }

    #[world_method(category = "NPCs|Memory")]
    fn set_yes_no(
        world: &mut World,
        entity: Entity,
        name: String,
        value: bool,
    ) -> Result<(), String> {
        remember(world, entity, name, Value::YesNo(value))
    }

    #[world_method(category = "NPCs|Memory")]
    fn set_text(
        world: &mut World,
        entity: Entity,
        name: String,
        value: String,
    ) -> Result<(), String> {
        remember(world, entity, name, Value::Text(value))
    }

    #[world_method(category = "NPCs|Memory")]
    fn set_object(
        world: &mut World,
        entity: Entity,
        name: String,
        value: Entity,
    ) -> Result<(), String> {
        remember(world, entity, name, Value::Object(value.bits()))
    }

    #[world_method(category = "NPCs|Memory")]
    fn set_position(
        world: &mut World,
        entity: Entity,
        name: String,
        value: Vec3,
    ) -> Result<(), String> {
        remember(
            world,
            entity,
            name,
            Value::Position(value.as_dvec3().to_array()),
        )
    }

    /// Forget a memory value.
    #[world_method(category = "NPCs|Memory")]
    fn clear_value(world: &mut World, entity: Entity, name: String) -> Result<(), String> {
        remember(world, entity, name, Value::None)
    }

    /// Whether a memory value holds anything.
    #[world_method(category = "NPCs|Memory")]
    fn is_value_set(world: &World, entity: Entity, name: String) -> Result<bool, String> {
        Ok(recall(world, entity, &name)?.is_set())
    }

    #[world_method(category = "NPCs|Memory")]
    fn get_number(world: &World, entity: Entity, name: String) -> Result<f64, String> {
        recall(world, entity, &name)?
            .number()
            .ok_or_else(|| format!("`{name}` holds no number"))
    }

    #[world_method(category = "NPCs|Memory")]
    fn get_yes_no(world: &World, entity: Entity, name: String) -> Result<bool, String> {
        Ok(recall(world, entity, &name)? == Value::YesNo(true))
    }

    #[world_method(category = "NPCs|Memory")]
    fn get_text(world: &World, entity: Entity, name: String) -> Result<String, String> {
        match recall(world, entity, &name)? {
            Value::Text(text) => Ok(text),
            _ => Err(format!("`{name}` holds no text")),
        }
    }

    #[world_method(category = "NPCs|Memory")]
    fn get_object(world: &World, entity: Entity, name: String) -> Result<Entity, String> {
        match recall(world, entity, &name)? {
            Value::Object(object) => Ok(Entity::from_bits(object)),
            _ => Err(format!("`{name}` holds no object")),
        }
    }

    #[world_method(category = "NPCs|Memory")]
    fn get_position(world: &World, entity: Entity, name: String) -> Result<Vec3, String> {
        match recall(world, entity, &name)? {
            Value::Position(at) => Ok(DVec3::from_array(at).as_vec3()),
            _ => Err(format!("`{name}` holds no position")),
        }
    }
}

pub const BEHAVIOR_EVENT: &str = "AiControllerComponent.behavior_event";

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: AI_CONTROLLER_CLASS_NAME,
        descriptor: || EventDescriptor::dynamic(BEHAVIOR_EVENT, [("name", FieldType::Str)]),
        declaration: || EventDecl {
            name: BEHAVIOR_EVENT.into(),
            fields: vec![EventField::new("name", Type::Str)],
        },
    }
}

// ── An NPC's mind ───────────────────────────────────────────────────────────

/// What a controller's NPC is thinking, on the component's entity.
#[derive(Default)]
pub struct Brain {
    /// It should be running.
    asked: bool,
    /// Begin again.
    again: bool,
    /// The behavior a script asked for in place of the component's.
    wanted: Option<String>,
    /// The one `runner` runs, and the state of the files then.
    file: String,
    revision: u64,
    pub runner: Option<Runner>,
    pub(crate) tasks: Tasks,
    /// Set before the tree was there, by name.
    early: Vec<(String, Value)>,
    /// Why it does not run.
    pub problem: Option<String>,
    /// When it last decided.
    at: f64,
    /// Its object's agent and senses then.
    agent: Option<Entity>,
    senses: Option<Entity>,
    /// The revision of the senses that `runner` knows of.
    known: AtomicU32,
}

impl Brain {
    /// The cards it is in, from the one below the top down.
    pub fn branch(&self) -> String {
        let Some(runner) = &self.runner else {
            return "does nothing".into();
        };
        let cards = &runner.tree().cards;
        let active = (0..cards.len()).filter(|&card| runner.is_active(card));
        let named = active.filter(|&card| cards[card].parent.is_some() || cards.len() == 1);
        let names: Vec<&str> = named.map(|card| &*cards[card].name).collect();
        names.join(" > ")
    }
}

fn with_brain(
    world: &mut World,
    instance: Entity,
    change: impl FnOnce(&mut Brain),
) -> Result<(), String> {
    let Some(starts) = world
        .get::<AiControllerComponent>(instance)
        .map(|controller| controller.starts_by_itself)
    else {
        return Err(format!("{AI_CONTROLLER_CLASS_NAME} is missing"));
    };
    if let Some(mut brain) = world.get_mut::<Brain>(instance) {
        change(&mut brain);
        return Ok(());
    }
    let mut brain = Brain {
        asked: starts,
        ..Brain::default()
    };
    change(&mut brain);
    world.insert(instance, brain);
    show_to_players(world, instance);
    Ok(())
}

/// Set a memory value by name, from outside the tree.
pub fn remember(
    world: &mut World,
    instance: Entity,
    name: String,
    value: Value,
) -> Result<(), String> {
    let mut known = Ok(());
    with_brain(world, instance, |brain| {
        let Some(runner) = &mut brain.runner else {
            brain.early.push((name, value));
            return;
        };
        known = put(runner, &name, value);
    })?;
    known
}

fn put(runner: &mut Runner, name: &str, value: Value) -> Result<(), String> {
    let slot = runner
        .slot(name)
        .ok_or_else(|| format!("the behavior remembers nothing called `{name}`"))?;
    let value = match (runner.tree().memory[slot].value_type, value) {
        (_, Value::None) => Value::None,
        (ValueType::Number, value) if value.number().is_some() => {
            Value::Number(value.number().unwrap_or_default())
        }
        (ValueType::Integer, value) if value.number().is_some() => {
            Value::Integer(value.number().unwrap_or_default() as i64)
        }
        (ValueType::YesNo, value @ Value::YesNo(_))
        | (ValueType::Text, value @ Value::Text(_))
        | (ValueType::Object, value @ Value::Object(_))
        | (ValueType::Position, value @ Value::Position(_)) => value,
        _ => return Err(format!("`{name}` holds something else")),
    };
    runner.set(slot, value);
    Ok(())
}

fn recall(world: &World, instance: Entity, name: &str) -> Result<Value, String> {
    let brain = world
        .get::<Brain>(instance)
        .ok_or("the behavior has not begun")?;
    let runner = brain.runner.as_ref().ok_or("the behavior has not begun")?;
    let slot = runner
        .slot(name)
        .ok_or_else(|| format!("the behavior remembers nothing called `{name}`"))?;
    Ok(runner.memory()[slot].clone())
}

/// The files of the level's behaviors, on an entity of its own components.
struct BehaviorsHere(Arc<Mutex<Behaviors>>);

fn behaviors(world: &mut World, home: Entity) -> Arc<Mutex<Behaviors>> {
    if let Some((_, here)) = world.query::<&BehaviorsHere>().next() {
        return here.0.clone();
    }
    let fresh = Arc::new(Mutex::new(Behaviors::default()));
    world.insert(home, BehaviorsHere(fresh.clone()));
    fresh
}

/// A file of the project changed: NPCs that run it begin it again, with what
/// they remember.
pub fn file_changed(world: &mut World, path: &Path) -> usize {
    world
        .query::<&BehaviorsHere>()
        .next()
        .map_or(0, |(_, here)| here.0.clone().lock().changed(path))
}

/// Let the NPCs decide to whom something happened. Call it once a frame, where
/// scripts run.
pub fn think(world: &mut World, scripts: &mut dyn ScriptHost, seconds: f32) {
    if !has_authority(world) {
        return;
    }
    senses::look(world, seconds);
    profiling::profile_scope!("NPCs::Behaviors");
    let Some((home, _)) = world.query::<&AiControllerComponent>().next() else {
        return;
    };
    let seconds = f64::from(seconds);
    let shared = behaviors(world, home);
    let mut shared = shared.lock();
    shared.clock += seconds;
    shared.frame += 1;
    let now = Now {
        clock: shared.clock,
        seconds,
        frame: shared.frame,
        revision: shared.revision(),
    };
    if world.query::<&AiControllerComponent>().count() != world.query::<&Brain>().count() {
        let all = world.query::<&AiControllerComponent>();
        let new = all.map(|(instance, _)| instance);
        let new: Vec<Entity> = new
            .filter(|&instance| world.get::<Brain>(instance).is_none())
            .collect();
        for instance in new {
            let _ = with_brain(world, instance, |_| {});
        }
    }
    let list = who_is_due(world, &now);
    let (started, time) = (Instant::now(), Part::Deciding.time());
    for (index, due) in list.into_iter().enumerate() {
        if index % AT_LEAST == 0 && index > 0 && started.elapsed() > time {
            break;
        }
        let Some(mut held) = world.get_mut::<Brain>(due.instance) else {
            continue;
        };
        let mut brain = std::mem::take(&mut *held);
        drop(held);
        let mut game = Game {
            world: &mut *world,
            scripts: &mut *scripts,
            instance: due.instance,
            owner: due.owner,
        };
        step(&mut game, &mut brain, &mut shared, due.enabled, &now);
        // A task may have asked for something of its own NPC meanwhile.
        if let Some(mut held) = world.get_mut::<Brain>(due.instance) {
            brain.early.append(&mut held.early);
            *held = brain;
        }
    }
}

/// The moment NPCs decide in.
struct Now {
    clock: f64,
    /// Since the last frame.
    seconds: f64,
    frame: u64,
    /// The state of the behaviors' files.
    revision: u64,
}

struct Due {
    instance: Entity,
    owner: Entity,
    enabled: bool,
    since: f64,
}

/// Those who have something to decide, who waited longest first.
fn who_is_due(world: &World, now: &Now) -> Vec<Due> {
    profiling::profile_scope!("NPCs::WhoIsDue");
    let all: Vec<_> = world
        .query::<(&AiControllerComponent, &ComponentOwner, &Brain)>()
        .collect();
    let turns = if all.len() > FEW { TURNS } else { 1 };
    let turn = now.frame as usize % turns;
    let all = all.into_par_iter().with_min_len(TOGETHER).enumerate();
    let all = all.filter(|(n, (_, (.., brain)))| n % turns == turn || brain.tasks.is_busy());
    let mut due: Vec<Due> = all
        .map(|(_, one)| one)
        .filter(|(_, (controller, link, brain))| {
            brain.is_due(world, controller, link.entity(), decides(world, link), now)
        })
        .map(|(instance, (_, link, brain))| Due {
            instance,
            owner: link.entity(),
            enabled: decides(world, link),
            since: brain.at,
        })
        .collect();
    due.sort_by(|a, b| a.since.total_cmp(&b.since));
    due
}

/// Whether the controller at `link` decides for its NPC here.
fn decides(world: &World, link: &ComponentOwner) -> bool {
    link.is_enabled() && is_own(world, link.entity())
}

impl Brain {
    /// Whether [`step`] would do anything.
    fn is_due(
        &self,
        world: &World,
        controller: &AiControllerComponent,
        owner: Entity,
        enabled: bool,
        now: &Now,
    ) -> bool {
        let wanted = self.wanted.as_deref();
        let file = wanted.unwrap_or_else(|| controller.behavior_asset.trim());
        let runs = enabled && self.asked && !file.is_empty();
        let stale = self.again || self.file != file || self.revision != now.revision;
        let Some(runner) = &self.runner else {
            return runs && (stale || self.problem.is_none());
        };
        let elapsed = now.clock - self.at;
        if !runs
            || stale
            || !self.early.is_empty()
            || runner.is_due(elapsed)
            || self.tasks.is_due(world, self.agent, now.clock)
        {
            return true;
        }
        if (now.frame / TURNS as u64 + owner.bits()) % LOOKED_OVER == 0
            && (self.agent, self.senses)
                != (tasks::agent_of(world, owner), senses::of(world, owner))
        {
            return true;
        }
        let Some(senses) = self.senses else {
            return false;
        };
        let known = senses::revision(world, senses);
        if self.known.swap(known, Ordering::Relaxed) == known {
            return false;
        }
        let memory = runner.tree().memory.iter().zip(runner.memory());
        memory.into_iter().any(|(slot, before)| {
            let sense = slot.sense.as_deref();
            sense.is_some_and(|sense| senses::fill(world, owner, sense, slot.value_type) != *before)
        })
    }
}

fn step(game: &mut Game, brain: &mut Brain, shared: &mut Behaviors, enabled: bool, now: &Now) {
    let Some(controller) = game.world.get::<AiControllerComponent>(game.instance) else {
        return;
    };
    let file = brain
        .wanted
        .clone()
        .unwrap_or_else(|| controller.behavior_asset.trim().to_owned());
    let runs = enabled && brain.asked && !file.is_empty();
    let stale = brain.again || brain.file != file || brain.revision != shared.revision();
    if brain.runner.is_some() && (!runs || (stale && (brain.again || brain.file != file))) {
        end(game, brain);
    }
    if !runs {
        return;
    }
    if brain.runner.is_none() || stale {
        match shared.get(&file) {
            None => {
                // It goes on as it was until the new file is read.
                if brain.runner.is_none() {
                    return;
                }
            }
            Some(outcome) => {
                for module in shared.modules() {
                    if let Err(error) = game.scripts.load(&module.bytes, &module.path) {
                        tracing::warn!("{}: {error}", module.path.display());
                    }
                }
                if brain.runner.is_none() {
                    brain.at = now.clock - now.seconds;
                }
                begin(game, brain, &file, outcome, shared.revision());
            }
        }
    }
    let Some(runner) = &mut brain.runner else {
        return;
    };
    for (name, value) in brain.early.drain(..) {
        if let Err(error) = put(runner, &name, value) {
            tracing::warn!("{file}: {error}");
        }
    }
    brain.agent = tasks::agent_of(game.world, game.owner);
    brain.senses = senses::of(game.world, game.owner);
    if let Some(senses) = brain.senses {
        *brain.known.get_mut() = senses::revision(game.world, senses);
    }
    for slot in 0..runner.tree().memory.len() {
        let known = &runner.tree().memory[slot];
        if let Some(sense) = known.sense.as_deref() {
            let value = senses::fill(game.world, game.owner, sense, known.value_type);
            runner.set(slot, value);
        }
    }
    let elapsed = now.clock - brain.at;
    brain.at = now.clock;
    let tasks = &mut brain.tasks;
    tasks.ended(game, now.clock, elapsed, |run, ok| runner.finish(run, ok));
    runner.update(elapsed, &mut brain.tasks.host(game));
    if runner.is_too_busy() {
        tracing::warn!(
            "{file} never waits: it does more in one frame than it may, and goes on in the next"
        );
    }
}

fn end(game: &mut Game, brain: &mut Brain) {
    if let Some(mut runner) = brain.runner.take() {
        runner.stop(&mut brain.tasks.host(game));
    }
}

fn begin(game: &mut Game, brain: &mut Brain, file: &str, outcome: Outcome, revision: u64) {
    brain.tasks.begin(game);
    let same = brain.file == file && !brain.again;
    let before = brain
        .runner
        .as_ref()
        .map(|runner| (runner.tree().clone(), runner.memory().to_vec()));
    brain.revision = revision;
    let tree = match outcome {
        Ok(tree) => tree,
        Err(problem) => {
            // What ran goes on while its author mends the file.
            if brain.problem.as_ref() != Some(&problem) {
                tracing::warn!("{file} does not run: {problem}");
            }
            brain.problem = Some(problem);
            brain.file = file.to_owned();
            return;
        }
    };
    // Another file of the project changed, not this one.
    if same
        && before
            .as_ref()
            .is_some_and(|(running, _)| Arc::ptr_eq(running, &tree))
    {
        return;
    }
    end(game, brain);
    let mut runner = Runner::new(tree.clone(), game.instance.bits());
    if let Some(controller) = game.world.get::<AiControllerComponent>(game.instance) {
        for (name, json) in &controller.values.0 {
            let Some(slot) = runner.slot(name).filter(|&slot| tree.memory[slot].per_npc) else {
                tracing::warn!("{file} has no `{name}` to set on each NPC");
                continue;
            };
            let value = match (tree.memory[slot].value_type, json) {
                (ValueType::Object, Json::String(id)) => {
                    let object = game.world.entity_for(id);
                    if object.is_none() {
                        tracing::warn!("{file}: `{name}` is an object that is not in the level");
                    }
                    object.map_or(Value::None, |object| Value::Object(object.bits()))
                }
                (value_type, json) => Value::read(value_type, json),
            };
            runner.set(slot, value);
        }
    }
    if let Some((old, memory)) = before.filter(|_| same) {
        carry(&old, &memory, &mut runner);
    }
    (brain.file, brain.again, brain.problem, brain.runner) =
        (file.to_owned(), false, None, Some(runner));
}

/// What was remembered, into the new tree's values of the same id and type.
fn carry(old: &Tree, memory: &[Value], runner: &mut Runner) {
    let tree = runner.tree().clone();
    for (from, value) in old.memory[..old.own].iter().zip(memory) {
        let to = tree.memory[..tree.own]
            .iter()
            .position(|slot| slot.id == from.id && slot.value_type == from.value_type);
        if let Some(to) = to {
            runner.set(to, value.clone());
        }
    }
}
