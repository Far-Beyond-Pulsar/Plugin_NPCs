//! Running a behavior on an NPC.
//!
//! [`look`] and then [`think`] are called in the game's script phase, once a
//! frame. What can be found out by reading alone is in [`look`], so that a frame
//! may be drawn from the level meanwhile. [`think`] finds on all cores the NPCs
//! to whom something happened; for those it tells the tree what ended, lets it
//! decide and starts the tasks it chose. What the tasks do is in [`crate::tasks`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use engine_backend::scene::game_hooks::ScriptHost;
use engine_class_derive::{engine_class, world_component};
use glam::{DVec3, Vec3};
use npcs_behavior::document::{NEAREST as NEAREST_SENSE, ValueType};
use npcs_behavior::runner::Runner;
use npcs_behavior::tree::{Tree, Value};
use npcs_behavior::why;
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
use crate::budget::{self, Part};
use crate::claims;
use crate::costs::Planning;
use crate::navigation;
use crate::senses::{self, nearest};
use crate::squad;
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
/// Seconds an NPC keeps what it decides after someone looked at it: long enough
/// to ask what it did, not only what it does.
const KEPT_FOR: f64 = 60.0;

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

/// The mind of an NPC as a file holds it. What its senses fill in is not here:
/// they do so again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    /// The behavior a script gave it in place of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behavior: Option<String>,
    /// The memory values that are not as they began, null for a cleared one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, Json>,
}

impl Remembered {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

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
    /// What it remembers now, for the same two.
    #[serde(skip_serializing_if = "Remembered::is_empty")]
    pub remembers: Remembered,
}

impl Default for AiControllerComponent {
    fn default() -> Self {
        Self {
            behavior_asset: BehaviorPath::default(),
            starts_by_itself: true,
            values: MemoryValues::default(),
            began_at: None,
            remembers: Remembered::default(),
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
    /// The memory as the behavior began with, and as the component has it.
    first: Vec<Value>,
    kept: Vec<Value>,
    /// The behavior has begun here, so it knows more than the component.
    knows: bool,
    /// Set before the tree was there, by name.
    early: Vec<(String, Value)>,
    /// Someone looked at what it thinks ([`crate::watch::look`]): what it
    /// decides is kept until `kept_until`, by the game's clock. A flag, for the
    /// game does the keeping: an editor that looks on may be another library.
    pub(crate) is_looked_at: bool,
    kept_until: f64,
    /// Why it does not run.
    pub problem: Option<String>,
    /// When it last decided.
    at: f64,
    /// Its object's agent and senses then.
    agent: Option<Entity>,
    senses: Option<Entity>,
    /// The revision of the senses that `runner` knows of.
    known: AtomicU32,
    /// What the `nearest` sense found, by memory slot.
    near: Vec<Near>,
    /// When it looks for them again, by the game's clock.
    near_at: f64,
    /// Something other than before was found, and `runner` has not heard.
    near_changed: bool,
    /// Its squad, how far its board was when `runner` last heard, and the
    /// values it has from there, by slot.
    squad: Option<String>,
    squad_seen: u64,
    lent: BTreeMap<usize, Value>,
}

/// What the `nearest` sense found for one memory value.
pub(crate) struct Near {
    slot: usize,
    object: Option<Entity>,
    value: Value,
}

impl Brain {
    /// The behavior it runs, by its file in the project.
    pub fn file(&self) -> &str {
        &self.file
    }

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

    /// The plans it carries out, a line each.
    pub fn plans(&self) -> Vec<String> {
        self.runner.as_ref().map(why::plans).unwrap_or_default()
    }
}

fn with_brain(
    world: &mut World,
    instance: Entity,
    change: impl FnOnce(&mut Brain),
) -> Result<(), String> {
    let Some((starts, wanted)) = world
        .get::<AiControllerComponent>(instance)
        .map(|it| (it.starts_by_itself, it.remembers.behavior.clone()))
    else {
        return Err(format!("{AI_CONTROLLER_CLASS_NAME} is missing"));
    };
    if let Some(mut brain) = world.get_mut::<Brain>(instance) {
        change(&mut brain);
        return Ok(());
    }
    let mut brain = Brain {
        asked: starts || wanted.is_some(),
        wanted,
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

/// What a [`look`] found nearest to each of these, until [`think`] has it.
pub(crate) type Sought = Vec<(Entity, Vec<Near>)>;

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

/// Find out what NPCs see and hear and what is nearest to them, by reading
/// alone. Call it once a frame, before [`think`], which makes it known.
pub fn look(world: &World, seconds: f32) {
    if !has_authority(world) {
        return;
    }
    senses::look(world, seconds);
    if let Some((_, here)) = world.query::<&BehaviorsHere>().next() {
        let shared = &mut *here.0.lock();
        shared.sought = seek(world, &mut shared.near, shared.clock);
    }
}

/// Let the NPCs decide to whom something happened. Call it once a frame, where
/// scripts run.
pub fn think(world: &mut World, scripts: &mut dyn ScriptHost, seconds: f32) {
    if !has_authority(world) {
        return;
    }
    senses::notice(world);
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
    shared.costs.frame(now.clock, now.frame);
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
    let sought = std::mem::take(&mut shared.sought);
    find(world, sought, now.clock);
    squad::forget_gone(world);
    let list = who_is_due(world, &now);
    let (started, time) = (Instant::now(), Part::Deciding.time());
    for (index, due) in list.iter().enumerate() {
        if index % AT_LEAST == 0 && index > 0 && started.elapsed() > time {
            for left in &list[index..] {
                shared.costs.waits(left.instance, now.clock, now.frame);
            }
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
        let took = Instant::now();
        step(&mut game, &mut brain, &mut shared, due.enabled, &now);
        let took = took.elapsed();
        let planning = brain.tasks.take_planning();
        let file = &brain.file;
        if brain.runner.is_some() {
            shared.costs.decided(due.instance, file, now.clock, took);
            if planning != Planning::default() {
                shared.costs.planned(due.instance, file, planning);
            }
        }
        // A task may have asked for something of its own NPC meanwhile.
        if let Some(mut held) = world.get_mut::<Brain>(due.instance) {
            brain.early.append(&mut held.early);
            *held = brain;
        }
    }
}

/// What deciding cost of late ([`Costs::lines`](crate::costs::Costs::lines)).
pub(crate) fn cost_lines(world: &World, instance: Entity) -> Vec<String> {
    let here = world.query::<&BehaviorsHere>().next();
    here.map_or_else(Vec::new, |(_, here)| {
        here.0.lock().costs.lines(instance, Part::Deciding.time())
    })
}

/// What planning cost of late ([`Costs::planning_lines`]); `plans` says
/// `instance` has a Plan card.
///
/// [`Costs::planning_lines`]: crate::costs::Costs::planning_lines
pub(crate) fn planning_lines(world: &World, instance: Entity, plans: bool) -> Vec<String> {
    let here = world.query::<&BehaviorsHere>().next();
    here.map_or_else(Vec::new, |(_, here)| {
        let whole = budget::whole_frame();
        here.0.lock().costs.planning_lines(instance, plans, whole)
    })
}

/// Look for what the `nearest` sense of NPCs is to find, whose turn it is. It
/// has a quarter of what looking may take of a frame.
fn seek(world: &World, index: &mut nearest::Index, clock: f64) -> Sought {
    let mut due: Vec<(Entity, Entity, f64)> = world
        .query::<(&AiControllerComponent, &ComponentOwner, &Brain)>()
        .filter(|(_, (_, link, brain))| {
            // The clock starts again when the level does.
            let waits = (clock..=clock + nearest::EVERY).contains(&brain.near_at);
            !brain.near.is_empty() && !waits && decides(world, link)
        })
        .map(|(instance, (_, link, brain))| (instance, link.entity(), brain.near_at))
        .collect();
    index.forget_unasked(clock);
    if due.is_empty() {
        return Vec::new();
    }
    profiling::profile_scope!("NPCs::Nearest");
    due.sort_by(|a, b| a.2.total_cmp(&b.2));
    let navigation = navigation::of(world);
    let navigation = navigation.as_ref().map(|navigation| navigation.read());
    let (started, time) = (Instant::now(), Part::Looking.time() / 4);
    let mut found = Vec::new();
    for (n, &(instance, owner, _)) in due.iter().enumerate() {
        if n % AT_LEAST == 0 && n > 0 && started.elapsed() > time {
            break;
        }
        let Some(brain) = world.get::<Brain>(instance) else {
            continue;
        };
        let Some(runner) = &brain.runner else {
            continue;
        };
        let seeker = nearest::Seeker::new(world, navigation.as_deref(), owner);
        let near = search(world, index, seeker, runner.tree(), &brain.near, clock);
        found.push((instance, near));
    }
    found
}

/// Tell those who looked for something what was `sought` for them.
fn find(world: &mut World, sought: Sought, clock: f64) {
    for (instance, near) in sought {
        let Some(mut brain) = world.get_mut::<Brain>(instance) else {
            continue;
        };
        // Those found at once do not all look again at once.
        let apart = (instance.bits() % 16) as f64 / 64.0;
        brain.near_at = clock + nearest::EVERY - apart;
        let changed = near.len() != brain.near.len()
            || near
                .iter()
                .zip(&brain.near)
                .any(|(a, b)| a.value != b.value);
        brain.near_changed |= changed;
        brain.near = near;
    }
}

/// What `tree` has the `nearest` sense find for `seeker`. `had` is what it
/// found before.
fn search(
    world: &World,
    index: &mut nearest::Index,
    seeker: Option<nearest::Seeker>,
    tree: &Tree,
    had: &[Near],
    clock: f64,
) -> Vec<Near> {
    let slots = tree.memory.iter().enumerate();
    slots
        .filter_map(|(slot, known)| Some((slot, known, known.near.as_ref()?)))
        .map(|(slot, known, near)| {
            index.refresh(world, &near.class, clock);
            let had = had.iter().find(|had| had.slot == slot);
            let had = had.and_then(|had| had.object);
            let found = seeker
                .as_ref()
                .and_then(|seeker| index.find(seeker, near, had));
            Near {
                slot,
                object: found.map(|(object, _)| object),
                value: nearest::value(found, known.value_type),
            }
        })
        .collect()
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
            || self.near_changed
            // A held NPC decides nothing, but goes on when nobody watches it.
            || (runner.held().is_some() && (self.is_looked_at || now.clock >= self.kept_until))
            || (self.squad.as_deref())
                .is_some_and(|squad| squad::revision(world, squad) != self.squad_seen)
            || runner.is_due(elapsed)
            || self.tasks.is_due(world, self.agent, now.clock)
        {
            return true;
        }
        if (now.frame / TURNS as u64 + owner.bits()) % LOOKED_OVER == 0
            && ((self.agent, self.senses)
                != (tasks::agent_of(world, owner), senses::of(world, owner))
                || self.squad != squad::of(world, owner).map(|member| member.name()))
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
            let sense = sense.filter(|&sense| sense != NEAREST_SENSE);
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
        // Another server has it now and hands it back as it is then.
        brain.knows &= is_own(game.world, game.owner);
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
    if std::mem::take(&mut brain.is_looked_at) {
        brain.kept_until = now.clock + KEPT_FOR;
    }
    runner.watch(now.clock < brain.kept_until);
    if now.clock >= brain.kept_until {
        runner.release();
    }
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
    // A tree that just began has what is nearest before it decides.
    if brain.near.is_empty() && runner.tree().memory.iter().any(|slot| slot.near.is_some()) {
        let navigation = navigation::of(game.world);
        let navigation = navigation.as_ref().map(|navigation| navigation.read());
        let seeker = nearest::Seeker::new(game.world, navigation.as_deref(), game.owner);
        let (world, index) = (&*game.world, &mut shared.near);
        brain.near = search(world, index, seeker, runner.tree(), &[], now.clock);
        brain.near_at = now.clock + nearest::EVERY * (game.instance.bits() % 16) as f64 / 16.0;
    }
    brain.near_changed = false;
    let member = squad::of(game.world, game.owner);
    let squad = member.as_ref().map(squad::SquadComponent::name);
    if brain.squad.is_some() && brain.squad != squad {
        squad::leave(game.world, game.owner);
        for slot in std::mem::take(&mut brain.lent).into_keys() {
            let nothing = runner.tree().memory[slot].default.clone();
            runner.set(slot, nothing);
        }
    }
    for near in &brain.near {
        runner.set(near.slot, near.value.clone());
    }
    for slot in 0..runner.tree().memory.len() {
        let known = &runner.tree().memory[slot];
        if let Some(sense) = known
            .sense
            .as_deref()
            .filter(|&sense| sense != NEAREST_SENSE)
        {
            let mut value = senses::fill(game.world, game.owner, sense, known.value_type);
            if let Some(member) = &member {
                let name = known.name.clone();
                value = squad::sensed(game.world, member, game.owner, &name, value);
            }
            runner.set(slot, value);
        }
    }
    if let Some(member) = &member {
        squad::share(game.world, member, game.owner, runner, &mut brain.lent);
    }
    brain.squad = squad;
    brain.squad_seen =
        (brain.squad.as_deref()).map_or(0, |squad| squad::revision(game.world, squad));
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
    keep(game.world, game.instance, brain);
}

/// Put what the NPC remembers into its component, if that is something else.
fn keep(world: &mut World, instance: Entity, brain: &mut Brain) {
    let Some(runner) = &brain.runner else {
        return;
    };
    let own = runner.tree().own;
    let slots = runner.tree().memory[..own].iter().enumerate();
    let mut slots = slots.filter(|(_, slot)| slot.sense.is_none());
    let memory = runner.memory();
    if brain.kept.len() == own && slots.all(|(n, _)| brain.kept[n] == memory[n]) {
        return;
    }
    // Most often one value is another than before. What a squad lends can
    // change without its value, so all are looked at then.
    let controller = world.get::<AiControllerComponent>(instance);
    let same = controller.is_some_and(|it| it.remembers.behavior == brain.wanted);
    if same && brain.kept.len() == own && brain.lent.is_empty() {
        for (n, slot) in runner.tree().memory[..own].iter().enumerate() {
            if memory[n] == brain.kept[n] {
                continue;
            }
            brain.kept[n] = memory[n].clone();
            if slot.sense.is_some() || runner.tree().is_for_a_plan(n) {
                continue;
            }
            let value = (memory[n] != brain.first[n])
                .then(|| write(world, &memory[n]))
                .flatten();
            let Some(mut controller) = world.get_mut::<AiControllerComponent>(instance) else {
                return;
            };
            let values = &mut controller.remembers.values;
            match value {
                Some(value) => match values.get_mut(&slot.name) {
                    Some(known) => *known = value,
                    None => drop(values.insert(slot.name.clone(), value)),
                },
                None => drop(values.remove(&slot.name)),
            }
        }
        return;
    }
    let slots = runner.tree().memory[..own].iter().enumerate();
    let values = slots
        .filter(|(n, slot)| slot.sense.is_none() && memory[*n] != brain.first[*n])
        .filter(|&(n, _)| !runner.tree().is_for_a_plan(n))
        // What it has from its squad is not its own to keep.
        .filter(|(n, _)| brain.lent.get(n) != Some(&memory[*n]))
        .filter_map(|(n, slot)| Some((slot.name.clone(), write(world, &memory[n])?)))
        .collect();
    let remembers = Remembered {
        behavior: brain.wanted.clone(),
        values,
    };
    brain.kept = memory[..own].to_vec();
    if let Some(mut controller) = world.get_mut::<AiControllerComponent>(instance)
        && controller.remembers != remembers
    {
        controller.remembers = remembers;
    }
}

/// A memory value as files hold it, objects by their id in the level.
fn write(world: &World, value: &Value) -> Option<Json> {
    Some(match value {
        Value::None => Json::Null,
        Value::Number(number) => (*number).into(),
        Value::Integer(number) => (*number).into(),
        Value::YesNo(yes) => (*yes).into(),
        Value::Text(text) => text.as_str().into(),
        Value::Object(object) => world.stable_id_of(Entity::from_bits(*object))?.into(),
        Value::Position(at) => at.to_vec().into(),
    })
}

/// What [`write`] wrote; nothing for an object that is not in the level.
fn read(world: &World, value_type: ValueType, json: &Json) -> Value {
    match (value_type, json) {
        (ValueType::Object, Json::String(id)) => world
            .entity_for(id)
            .map_or(Value::None, |object| Value::Object(object.bits())),
        (value_type, json) => Value::read(value_type, json),
    }
}

fn end(game: &mut Game, brain: &mut Brain) {
    if let Some(mut runner) = brain.runner.take() {
        runner.stop(&mut brain.tasks.host(game));
    }
    claims::release_all(game.world, game.owner);
    squad::leave(game.world, game.owner);
    brain.lent.clear();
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
    brain.near.clear();
    let mut runner = Runner::new(tree.clone(), game.instance.bits());
    if let Some(controller) = game.world.get::<AiControllerComponent>(game.instance) {
        for (name, json) in &controller.values.0 {
            let Some(slot) = runner.slot(name).filter(|&slot| tree.memory[slot].per_npc) else {
                tracing::warn!("{file} has no `{name}` to set on each NPC");
                continue;
            };
            let value = read(game.world, tree.memory[slot].value_type, json);
            if json.is_string() && !value.is_set() {
                tracing::warn!("{file}: `{name}` is an object that is not in the level");
            }
            runner.set(slot, value);
        }
        brain.first = runner.memory().to_vec();
        if !brain.knows {
            for (name, json) in &controller.remembers.values {
                if let Some(slot) = runner.slot(name) {
                    let value = read(game.world, tree.memory[slot].value_type, json);
                    runner.set(slot, value);
                }
            }
        }
    }
    brain.kept.clear();
    brain.knows = true;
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
