//! One NPC in the level, many in the game.

use engine_class_derive::{engine_class, world_component};
use glam::DVec3;
use pulsar_class::copied_child_id;
use pulsar_class::replication::{CopyOf, has_authority};
use pulsar_class::world as classes;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::set_world_transform;
use pulsar_scene_model::world_ext::{SceneWorldExt, SpawnObject};
use pulsar_scene_model::{Name, ObjectType, StableId, Transform, Visibility};
use pulsar_scenedb::{Entity, World};

use crate::agent::{self, NavAgentComponent};
use crate::controller::AiControllerComponent;
use crate::navigation;
use crate::planets::{Ups, way_around};
use crate::senses;
use crate::spots::{self, Want, random};

pub const NPC_GROUP_CLASS_NAME: &str = "NpcGroupComponent";

/// Copies made in one frame, of all groups together.
const PER_FRAME: usize = 16;
/// Metres they stand apart, where there is room.
const APART: f64 = 1.0;

/// Makes a group of its NPC when the game begins: copies of it with all that
/// is on it and in it, spread over the ground around it.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NpcGroupComponent {
    /// How many there will be, this one included.
    #[property(min = 1.0, max = 100000.0, step = 1.0)]
    pub count: u32,
    /// How far from it they stand, metres.
    #[property(min = 1.0, max = 10000.0, step = 1.0)]
    pub radius: f32,
}

impl Default for NpcGroupComponent {
    fn default() -> Self {
        Self {
            count: 10,
            radius: 10.0,
        }
    }
}

#[world_component]
impl NpcGroupComponent {}

/// Copy those there are too few of. `count` says how many are left to make,
/// so a game saved half way goes on, and one saved later makes no more.
pub fn gather(world: &mut World) {
    if !has_authority(world) {
        return;
    }
    let short: Vec<(Entity, Entity, NpcGroupComponent)> =
        attachments::enabled_components::<NpcGroupComponent>(world)
            .filter(|(_, npc, group)| group.count > 1 && agent::is_own(world, *npc))
            .map(|(instance, npc, group)| (instance, npc, group.clone()))
            .collect();
    if short.is_empty() {
        return;
    }
    // There has to be ground to stand on first.
    if navigation::of(world).is_some_and(|navigation| navigation.read().is_arriving()) {
        return;
    }
    profiling::profile_scope!("NPCs::Groups");
    let mut left = PER_FRAME;
    for (instance, npc, group) in short {
        let count = left.min(group.count as usize - 1);
        left -= count;
        let mut seed = instance.bits() ^ u64::from(group.count);
        let mut taken: Vec<DVec3> = Vec::new();
        let agent = attachments::enabled_components_of::<NavAgentComponent>(world, npc);
        let agent = agent
            .first()
            .map_or_else(Default::default, |(_, agent)| (*agent).clone());
        for _ in 0..count {
            let Some(at) = place(world, npc, &agent, group.radius, &taken, &mut seed) else {
                break;
            };
            taken.push(at);
            if let Err(why) = copy(world, npc, at, &mut seed) {
                tracing::warn!("an NPC of a group could not be made: {why}");
                break;
            }
        }
        if let Some(mut group) = world.get_mut::<NpcGroupComponent>(instance) {
            group.count -= count as u32;
        }
        if left == 0 {
            break;
        }
    }
}

/// Where the next one stands: on ground the NPC could walk to, or beside it in
/// a level without a navmesh.
pub(crate) fn place(
    world: &World,
    npc: Entity,
    agent: &NavAgentComponent,
    radius: f32,
    taken: &[DVec3],
    seed: &mut u64,
) -> Option<DVec3> {
    let here = senses::place(world, npc)?;
    let range = f64::from(radius.max(1.0));
    let mut best = (0.0, None);
    for _ in 0..4 {
        let found = spots::find(world, npc, agent, here, range, Want::Any, seed);
        let at = found.unwrap_or_else(|_| {
            let angle = random(seed) * std::f64::consts::TAU;
            let away = range * random(seed).sqrt();
            here + way_around(Ups::of(world).at(here), angle) * away
        });
        let nearest = taken.iter().map(|other| other.distance(at));
        let apart = nearest.fold(f64::INFINITY, f64::min);
        if apart > best.0 {
            best = (apart, Some(at));
        }
        if apart >= APART {
            break;
        }
    }
    best.1
}

/// Another `npc` at `at`, facing some way of its own.
pub(crate) fn copy(
    world: &mut World,
    npc: Entity,
    at: DVec3,
    seed: &mut u64,
) -> Result<Entity, String> {
    let parent = world.parent_of(npc);
    let copy = copy_object(world, npc, parent, None)?;
    let Some(mut pose) = pulsar_scene_model::hierarchy_transform::world_transform_of(world, copy)
    else {
        return Err("it is not in the level".into());
    };
    pose.position = at.to_array();
    pose.rotation[1] = (random(seed) * 360.0) as f32;
    set_world_transform(world, copy, pose);
    // Players' machines have the level too, and make it from that.
    let source = world.get::<StableId>(npc).map(|id| id.0.clone());
    if let Some(source) = source {
        world.insert(copy, CopyOf(source));
    }
    Ok(copy)
}

/// A copy of `source` and what is in it, under `parent`. `whole`: the id of the
/// copy this is a part of.
fn copy_object(
    world: &mut World,
    source: Entity,
    parent: Option<Entity>,
    whole: Option<&str>,
) -> Result<Entity, String> {
    let name = world.get::<Name>(source).map(|name| name.0.clone());
    let id = world.get::<StableId>(source).map(|id| match whole {
        Some(whole) => copied_child_id(whole, &id.0),
        None => free_id(world, &id.0),
    });
    let transform = world
        .get::<Transform>(source)
        .ok_or("it has no place")?
        .load();
    let spawn = SpawnObject {
        stable_id: id.clone(),
        name: name.unwrap_or_default(),
        parent,
        transform,
        visibility: world.get::<Visibility>(source).copied().unwrap_or_default(),
        object_type: (world.get::<ObjectType>(source).cloned()).unwrap_or(ObjectType::Empty),
    };
    // What its class makes is made by the class, the rest is copied.
    let built = world.get::<classes::BuiltFrom>(source).cloned();
    let class = built.zip(classes::class_instance_of(world, source));
    let is_of_class = class.is_some();
    let copy = match class {
        Some((built, instance)) => {
            let placed = classes::instantiate_template(world, &built.0, instance, spawn);
            placed.map_err(|error| error.to_string())?.root()
        }
        None => world
            .spawn_object(spawn)
            .map_err(|error| error.to_string())?,
    };
    let keep = |world: &World, instance: Entity| {
        attachments::meta(world, instance).is_some_and(|meta| {
            let made = meta.class_slot.is_some() || meta.class_name == pulsar_class::CLASS_INSTANCE;
            meta.class_name != NPC_GROUP_CLASS_NAME && !(is_of_class && made)
        })
    };
    pulsar_world_registry::duplicate_instances(world, source, copy, keep, false)
        .map_err(|error| error.to_string())?;
    // A copy is one, not the beginning of another group, and begins where it is.
    for instance in attachments::instances(world, copy) {
        if let Some(mut controller) = world.get_mut::<AiControllerComponent>(instance) {
            controller.began_at = None;
            controller.remembers = Default::default();
        }
        if let Some(mut group) = world.get_mut::<NpcGroupComponent>(instance) {
            group.count = 1;
        }
    }
    for child in world.children_of(Some(source)) {
        if !(is_of_class && classes::is_generated_child(world, child)) {
            copy_object(world, child, Some(copy), whole.or(id.as_deref()))?;
        }
    }
    Ok(copy)
}

/// `id` with the first number after it that nothing in the level has.
fn free_id(world: &World, id: &str) -> String {
    let mut number = 2;
    // Doubling, then back: a group of thousands is made one by one.
    let is_taken = |number: u32| world.entity_for(&format!("{id}_{number}")).is_some();
    while is_taken(number) {
        number *= 2;
    }
    let mut taken = number / 2;
    while number > taken + 1 {
        let middle = taken.midpoint(number);
        if is_taken(middle) {
            taken = middle;
        } else {
            number = middle;
        }
    }
    format!("{id}_{number}")
}
