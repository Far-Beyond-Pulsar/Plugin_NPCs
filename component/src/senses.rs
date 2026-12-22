//! What an NPC notices: who it sees, what it hears, who hurt it.
//!
//! Whatever can be noticed carries [`NoticeableComponent`], which also says
//! whose side it is on. [`SensesComponent`] is what notices. Sight tests
//! distance, side and angle first and spends rays only on what is left, a
//! fixed number a frame.

use std::collections::VecDeque;

use engine_class_derive::{engine_class, world_component};
use glam::{DVec3, Vec3};
use npcs_behavior::document::ValueType;
use npcs_behavior::tree::Value;
use physics_api::world::{Filter, Ray};
use pulsar_events::gamma::{DynValue, EventDescriptor, FieldType};
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use pulsar_world_registry::{ComponentEventRegistration, queue_component_event};

pub const SENSES_CLASS_NAME: &str = "SensesComponent";
pub const NOTICEABLE_CLASS_NAME: &str = "NoticeableComponent";

/// Seconds between two looks of one NPC.
const LOOK_EVERY: f32 = 0.15;
/// Rays all NPCs together may cast in a frame.
const RAYS: u32 = 96;
/// Noises that wait to be heard.
const NOISES: usize = 64;

/// Can be seen and heard, and is on a side.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NoticeableComponent {
    /// NPCs take anyone of another team for an enemy. Without one, nobody's
    /// enemy.
    #[property]
    pub team: String,
    /// Can be seen now. Turn it off for one who hides.
    #[property]
    pub visible: bool,
    /// Metres from its origin to its eyes.
    #[property(min = 0.0, max = 20.0, step = 0.05)]
    pub eye_height: f32,
    /// Metres from its origin to the middle of its body.
    #[property(min = 0.0, max = 20.0, step = 0.05)]
    pub body_height: f32,
}

impl Default for NoticeableComponent {
    fn default() -> Self {
        Self {
            team: String::new(),
            visible: true,
            eye_height: 1.6,
            body_height: 1.0,
        }
    }
}

#[world_component]
impl NoticeableComponent {}

#[pulsar_scenedb::component_methods]
impl NoticeableComponent {
    /// Make a noise here. Those who hear at least this far away hear it.
    #[world_method(category = "NPCs|Senses")]
    fn make_noise(world: &mut World, entity: Entity, reach: f32) -> Result<(), String> {
        let object = attachments::object_of(world, entity);
        let at = place(world, object).ok_or("it is not in the level")?;
        noise(
            world,
            Noise {
                at,
                reach,
                by: Some(object),
            },
        );
        Ok(())
    }

    /// Say that `by` hurt it, so that its senses know.
    #[world_method(category = "NPCs|Senses")]
    fn report_damage(world: &mut World, entity: Entity, by: Entity) -> Result<(), String> {
        let object = attachments::object_of(world, entity);
        let by = attachments::object_of(world, by);
        let at = place(world, by).ok_or("whoever did it is not in the level")?;
        if let Some((senses, _)) =
            attachments::enabled_components_of::<SensesComponent>(world, object)
                .into_iter()
                .next()
        {
            with_noticed(world, senses, |noticed| {
                noticed.attacker = Some(Known {
                    who: by,
                    at,
                    ago: 0.0,
                    plain: false,
                })
            });
        }
        Ok(())
    }
}

/// Sees, hears and feels.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct SensesComponent {
    /// How far it sees, metres. 0 is blind.
    #[property(min = 0.0, max = 1000.0, step = 0.5)]
    pub sight: f32,
    /// How wide it sees, degrees from side to side.
    #[property(min = 0.0, max = 360.0, step = 1.0)]
    pub angle: f32,
    /// Seen whatever way it faces, this near.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub always_within: f32,
    /// How far it hears, metres, however loud the noise. 0 is deaf.
    #[property(min = 0.0, max = 1000.0, step = 0.5)]
    pub hearing: f32,
    /// Seconds it goes on knowing of what it no longer sees, hears or feels.
    #[property(min = 0.0, max = 600.0, step = 0.5)]
    pub forgets_after: f32,
}

impl Default for SensesComponent {
    fn default() -> Self {
        Self {
            sight: 20.0,
            angle: 120.0,
            always_within: 1.5,
            hearing: 15.0,
            forgets_after: 5.0,
        }
    }
}

#[world_component]
impl SensesComponent {}

#[pulsar_scenedb::component_methods]
impl SensesComponent {
    /// Whether it sees this object now.
    #[world_method(category = "NPCs|Senses")]
    fn can_see(world: &World, entity: Entity, object: Entity) -> Result<bool, String> {
        let object = attachments::object_of(world, object);
        Ok(world.get::<Noticed>(entity).is_some_and(|noticed| {
            noticed
                .seen
                .iter()
                .any(|known| known.who == object && known.plain)
        }))
    }

    /// Forget everything noticed so far.
    #[world_method(category = "NPCs|Senses")]
    fn forget(world: &mut World, entity: Entity) -> Result<(), String> {
        with_noticed(world, entity, |noticed| {
            *noticed = Noticed {
                next_look: noticed.next_look,
                ..Noticed::default()
            }
        });
        Ok(())
    }
}

const SENSED: &str = "SensesComponent.sensed";
const LOST: &str = "SensesComponent.lost";
const HEARD: &str = "SensesComponent.heard";

macro_rules! event {
    ($name:expr, $field:literal, $kind:expr, $type:expr) => {
        pulsar_world_registry::inventory::submit! {
            ComponentEventRegistration {
                class_name: SENSES_CLASS_NAME,
                descriptor: || EventDescriptor::dynamic($name, [($field, $kind)]),
                declaration: || EventDecl { name: $name.into(), fields: vec![EventField::new($field, $type)] },
            }
        }
    };
}

event!(SENSED, "object", FieldType::U64, Type::Entity);
event!(LOST, "object", FieldType::U64, Type::Entity);
event!(HEARD, "by", FieldType::U64, Type::Entity);

#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub who: Entity,
    /// Where it was when it was last noticed.
    pub at: DVec3,
    /// Seconds since then.
    pub ago: f32,
    /// Noticed at the last look.
    pub plain: bool,
}

/// What a [`SensesComponent`] knows, on its entity.
#[derive(Clone, Debug, Default)]
pub struct Noticed {
    pub seen: Vec<Known>,
    pub heard: Option<(DVec3, Option<Entity>, f32)>,
    pub attacker: Option<Known>,
    next_look: f32,
}

fn with_noticed(world: &mut World, instance: Entity, change: impl FnOnce(&mut Noticed)) {
    if let Some(mut noticed) = world.get_mut::<Noticed>(instance) {
        change(&mut noticed);
        return;
    }
    // Spread over the frames, so that a crowd does not look all at once.
    let next_look = (instance.bits() % 16) as f32 / 16.0 * LOOK_EVERY;
    let mut noticed = Noticed {
        next_look,
        ..Noticed::default()
    };
    change(&mut noticed);
    world.insert(instance, noticed);
}

#[derive(Clone, Copy, Debug)]
pub struct Noise {
    pub at: DVec3,
    /// How far it carries, metres.
    pub reach: f32,
    pub by: Option<Entity>,
}

/// Noises made since the last look.
#[derive(Default)]
struct Noises(VecDeque<Noise>);

pub fn noise(world: &mut World, noise: Noise) {
    // On the first thing that hears: with none, nobody does.
    let Some(home) = world
        .query::<&SensesComponent>()
        .next()
        .map(|(home, _)| home)
    else {
        return;
    };
    let holder = world.query::<&Noises>().next().map(|(holder, _)| holder);
    let holder = holder.unwrap_or_else(|| {
        world.insert(home, Noises::default());
        home
    });
    if let Some(mut noises) = world.get_mut::<Noises>(holder) {
        if noises.0.len() == NOISES {
            noises.0.pop_front();
        }
        noises.0.push_back(noise);
    }
}

fn place(world: &World, object: Entity) -> Option<DVec3> {
    world_matrix_of(world, object).map(|matrix| matrix.w_axis.truncate())
}

struct Other {
    object: Entity,
    team: String,
    visible: bool,
    at: DVec3,
    eyes: DVec3,
    body: DVec3,
}

/// Notice what there is to notice. Call it before NPCs decide.
pub fn look(world: &mut World, seconds: f32) {
    let lookers: Vec<(Entity, Entity, SensesComponent)> =
        attachments::enabled_components::<SensesComponent>(world)
            .map(|(instance, owner, senses)| (instance, owner, senses.clone()))
            .collect();
    if lookers.is_empty() {
        return;
    }
    profiling::profile_scope!("NPCs::Senses");
    let others: Vec<Other> = attachments::enabled_components::<NoticeableComponent>(world)
        .filter_map(|(_, object, noticeable)| {
            let at = place(world, object)?;
            let up = |metres: f32| at + DVec3::Y * f64::from(metres);
            let (eyes, body) = (up(noticeable.eye_height), up(noticeable.body_height));
            Some(Other {
                object,
                team: noticeable.team.trim().to_owned(),
                visible: noticeable.visible,
                at,
                eyes,
                body,
            })
        })
        .collect();
    let holder = world.query::<&Noises>().next().map(|(holder, _)| holder);
    let noises = holder
        .and_then(|holder| {
            world
                .get_mut::<Noises>(holder)
                .map(|mut noises| std::mem::take(&mut noises.0))
        })
        .unwrap_or_default();

    let mut rays = RAYS;
    for (instance, owner, senses) in lookers {
        let Some(matrix) = world_matrix_of(world, owner) else {
            continue;
        };
        with_noticed(world, instance, |_| {});
        let Some(mut noticed) = world.get::<Noticed>(instance).cloned() else {
            continue;
        };
        let before: Vec<Entity> = noticed.seen.iter().map(|known| known.who).collect();
        let here = matrix.w_axis.truncate();
        let me = others.iter().find(|other| other.object == owner);
        let team = me.map_or("", |me| &me.team);
        let is_enemy = |other: &Other| {
            other.object != owner
                && !team.is_empty()
                && !other.team.is_empty()
                && other.team != team
        };

        for known in noticed.seen.iter_mut().chain(&mut noticed.attacker) {
            known.ago += seconds;
        }
        if let Some((.., ago)) = &mut noticed.heard {
            *ago += seconds;
        }

        noticed.next_look -= seconds;
        // Out of rays: it looks first thing next frame.
        if noticed.next_look <= 0.0 && rays > 0 {
            noticed.next_look = LOOK_EVERY;
            let eyes = me.map_or(here + DVec3::Y * 1.6, |me| me.eyes);
            let facing = (-matrix.z_axis.truncate().as_vec3()).normalize_or_zero();
            for known in &mut noticed.seen {
                known.plain = false;
            }
            for other in others
                .iter()
                .filter(|other| other.visible && is_enemy(other))
            {
                let way = (other.body - eyes).as_vec3();
                let away = way.length();
                if away > senses.sight
                    || (away > senses.always_within && !within(facing, way, senses.angle))
                {
                    continue;
                }
                if !is_clear(world, eyes, other, owner, &mut rays) {
                    continue;
                }
                let known = Known {
                    who: other.object,
                    at: other.at,
                    ago: 0.0,
                    plain: true,
                };
                match noticed
                    .seen
                    .iter_mut()
                    .find(|known| known.who == other.object)
                {
                    Some(seen) => *seen = known,
                    None => noticed.seen.push(known),
                }
            }
        }
        for noise in &noises {
            let away = noise.at.distance(here);
            let friendly = noise.by.is_some_and(|by| {
                by == owner
                    || others
                        .iter()
                        .any(|other| other.object == by && !team.is_empty() && other.team == team)
            });
            if !friendly && away <= f64::from(senses.hearing.min(noise.reach)) {
                noticed.heard = Some((noise.at, noise.by, 0.0));
                let by = noise.by.unwrap_or(owner);
                queue_component_event(world, instance, HEARD, vec![DynValue::U64(by.bits())]);
            }
        }

        // What is gone from the level is not remembered either.
        let is_known =
            |known: &Known| known.ago <= senses.forgets_after && world.is_alive(known.who);
        noticed.seen.retain(is_known);
        noticed.attacker = noticed.attacker.filter(is_known);
        noticed.heard = noticed
            .heard
            .filter(|(.., ago)| *ago <= senses.forgets_after);
        let now: Vec<Entity> = noticed.seen.iter().map(|known| known.who).collect();
        if let Some(mut held) = world.get_mut::<Noticed>(instance) {
            *held = noticed;
        }
        for who in now.iter().filter(|who| !before.contains(who)) {
            queue_component_event(world, instance, SENSED, vec![DynValue::U64(who.bits())]);
        }
        for who in before.iter().filter(|who| !now.contains(who)) {
            queue_component_event(world, instance, LOST, vec![DynValue::U64(who.bits())]);
        }
    }
}

fn within(facing: Vec3, way: Vec3, angle: f32) -> bool {
    // Seen from above: a guard sees what stands on a box before it.
    let (facing, way) = (
        Vec3::new(facing.x, 0.0, facing.z),
        Vec3::new(way.x, 0.0, way.z),
    );
    angle >= 360.0 || facing.angle_between(way).to_degrees() <= angle * 0.5
}

/// Whether nothing solid is between: to its body, or else to its eyes.
fn is_clear(world: &World, from: DVec3, other: &Other, looker: Entity, rays: &mut u32) -> bool {
    let Some(physics) = physics_api::world::of(world) else {
        return true;
    };
    let ignore = [looker, other.object];
    let filter = Filter {
        ignore: &ignore,
        ..Filter::default()
    };
    [other.body, other.eyes].into_iter().any(|to| {
        *rays = rays.saturating_sub(1);
        let way = (to - from).as_vec3();
        physics
            .raycast(&Ray::new(from, way, way.length()), &filter)
            .is_none()
    })
}

/// What the senses of `object` keep in a memory value filled by `sense`.
pub fn fill(world: &World, object: Entity, sense: &str, value_type: ValueType) -> Value {
    let found = attachments::enabled_components_of::<SensesComponent>(world, object)
        .into_iter()
        .next();
    let Some(noticed) = found.and_then(|(instance, _)| world.get::<Noticed>(instance)) else {
        return Value::None;
    };
    let here = place(world, object).unwrap_or_default();
    let (at, who) = match sense {
        // The nearest of those in sight, else of those it lost.
        "seen" => {
            let rank = |known: &&Known| (!known.plain, known.at.distance_squared(here));
            let nearest = noticed.seen.iter().min_by(|a, b| {
                rank(a)
                    .partial_cmp(&rank(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            nearest.map(|known| (known.at, Some(known.who)))
        }
        "heard" => noticed.heard.map(|(at, by, _)| (at, by)),
        "attacker" => noticed.attacker.map(|known| (known.at, Some(known.who))),
        _ => None,
    }
    .map_or((None, None), |(at, who)| (Some(at), who));
    match value_type {
        ValueType::Object => who.map_or(Value::None, |who| Value::Object(who.bits())),
        ValueType::Position => at.map_or(Value::None, |at| Value::Position(at.to_array())),
        ValueType::YesNo => Value::YesNo(at.is_some()),
        _ => Value::None,
    }
}
