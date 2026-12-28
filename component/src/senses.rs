//! What an NPC notices: who it sees, what it hears, who hurt it.
//!
//! Whatever can be noticed carries [`NoticeableComponent`], which also says
//! whose side it is on. [`SensesComponent`] is what notices. [`look`]
//! goes through all of them.

mod look;
pub mod nearest;
mod player;

use atomic_refcell::AtomicRefCell;
use engine_class_derive::{engine_class, world_component};
use glam::DVec3;
use npcs_behavior::document::ValueType;
use npcs_behavior::tree::Value;
use pulsar_events::gamma::{EventDescriptor, FieldType};
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::{Parent, Transform};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::ComponentEventRegistration;
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};

pub(crate) use look::is_clear;
pub(crate) use look::players;
pub(crate) use look::team;
pub use look::{Noise, look, noise, notice};
pub use player::PLAYER_TEAM;

pub const SENSES_CLASS_NAME: &str = "SensesComponent";
pub const NOTICEABLE_CLASS_NAME: &str = "NoticeableComponent";

/// Can be seen and heard, and is on a side.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NoticeableComponent {
    /// NPCs take anyone of another team for an enemy, unless the project or
    /// the level says otherwise ([`crate::attitudes`]). Without one, nobody's
    /// enemy. A player without this component is noticed as one of `Player`.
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
    /// Make a noise here, which carries this many metres in the open. Walls,
    /// shut doors and corners on its way make that less.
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

    /// Set how two teams take each other: `friendly`, `neutral` or
    /// `hostile`. It goes both ways and is kept in saved games.
    #[world_method(category = "NPCs|Attitudes")]
    fn set_attitude(
        world: &mut World,
        _entity: Entity,
        team: String,
        other: String,
        attitude: String,
    ) -> Result<(), String> {
        crate::attitudes::set(world, &team, &other, &attitude)
    }

    /// How this one's team takes that of `object`: `friendly`, `neutral` or
    /// `hostile`.
    #[world_method(category = "NPCs|Attitudes")]
    fn attitude_to(world: &World, entity: Entity, object: Entity) -> Result<String, String> {
        let team_of = |object| {
            let found = attachments::enabled_components_of::<NoticeableComponent>(world, object);
            found.first().map_or("", |&(_, one)| one.team.as_str())
        };
        let own = team_of(attachments::object_of(world, entity));
        let their = team_of(attachments::object_of(world, object));
        Ok(crate::attitudes::between(world, own, their).name().into())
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
            let when = look::clock(world);
            with_mind(world, senses, |mind| {
                mind.attacker = Some(Known {
                    who: by,
                    at,
                    when,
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
            let mind = noticed.0.borrow();
            let mut seen = mind.seen.iter();
            seen.any(|known| known.who == object && known.plain)
        }))
    }

    /// Forget everything noticed so far.
    #[world_method(category = "NPCs|Senses")]
    fn forget(world: &mut World, entity: Entity) -> Result<(), String> {
        with_mind(world, entity, |mind| {
            *mind = Mind {
                forgot: mind.forgot.wrapping_add(1),
                revision: mind.revision,
                ..Mind::new(mind.next_look, mind.listened)
            };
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
struct Known {
    who: Entity,
    /// Where it was when it was last noticed, and when that was.
    at: DVec3,
    when: f64,
    /// Noticed when it was last looked at.
    plain: bool,
}

/// What a [`SensesComponent`] knows, on its entity.
struct Noticed(AtomicRefCell<Mind>);

#[derive(Clone, Default)]
struct Mind {
    seen: Vec<Known>,
    /// Where, by whom and when.
    heard: Option<(DVec3, Option<Entity>, f64)>,
    attacker: Option<Known>,
    next_look: f64,
    listened: f64,
    /// Which of many it looks at next.
    turn: u32,
    /// Moves when what it knows may have changed.
    revision: u32,
    /// How often it was made to forget.
    forgot: u32,
}

impl Mind {
    fn new(next_look: f64, listened: f64) -> Self {
        Self {
            next_look,
            listened,
            ..Self::default()
        }
    }
}

impl Noticed {
    fn new(next_look: f64, listened: f64) -> Self {
        Self(AtomicRefCell::new(Mind::new(next_look, listened)))
    }
}

fn with_mind(world: &mut World, instance: Entity, change: impl FnOnce(&mut Mind)) {
    if world.get::<Noticed>(instance).is_none() {
        let clock = look::clock(world);
        world.insert(instance, Noticed::new(clock, clock));
    }
    if let Some(noticed) = world.get::<Noticed>(instance) {
        let mut mind = noticed.0.borrow_mut();
        mind.revision = mind.revision.wrapping_add(1);
        change(&mut mind);
    }
}

/// The senses `object` has.
pub(crate) fn of(world: &World, object: Entity) -> Option<Entity> {
    let all = attachments::enabled_components_of::<SensesComponent>(world, object);
    all.first().map(|&(instance, _)| instance)
}

/// Moves when what the senses on `instance` know may have changed.
pub(crate) fn revision(world: &World, instance: Entity) -> u32 {
    let noticed = world.get::<Noticed>(instance);
    noticed.map_or(0, |noticed| noticed.0.borrow().revision)
}

pub(crate) fn place(world: &World, object: Entity) -> Option<DVec3> {
    if world.get::<Parent>(object).is_none() {
        let transform = world.get::<Transform>(object)?.load();
        return Some(DVec3::from_array(transform.position));
    }
    world_matrix_of(world, object).map(|matrix| matrix.w_axis.truncate())
}

/// Metres from its origin to the eyes and to the middle of the body of
/// `object`: a person's, of what has none.
pub(crate) fn heights(world: &World, object: Option<Entity>) -> (f64, f64) {
    let found = object
        .map(|object| attachments::enabled_components_of::<NoticeableComponent>(world, object));
    let person = NoticeableComponent::default();
    let body = found
        .iter()
        .flatten()
        .next()
        .map_or(&person, |(_, body)| body);
    (f64::from(body.eye_height), f64::from(body.body_height))
}

/// What an NPC knows of, for whoever shows it.
#[derive(Debug, Default)]
pub struct Knowledge {
    /// Who, where it was last, and whether it is seen now.
    pub seen: Vec<(Entity, DVec3, bool)>,
    pub heard: Option<DVec3>,
}

pub fn known(world: &World, object: Entity) -> Knowledge {
    let found = attachments::enabled_components_of::<SensesComponent>(world, object);
    let noticed = found.first();
    let Some(noticed) = noticed.and_then(|&(instance, _)| world.get::<Noticed>(instance)) else {
        return Knowledge::default();
    };
    let mind = noticed.0.borrow();
    let seen = mind.seen.iter().filter(|known| world.is_alive(known.who));
    Knowledge {
        seen: seen
            .map(|known| (known.who, known.at, known.plain))
            .collect(),
        heard: mind.heard.map(|(at, ..)| at),
    }
}

/// What the senses of `object` keep in a memory value filled by `sense`.
pub fn fill(world: &World, object: Entity, sense: &str, value_type: ValueType) -> Value {
    let Some(noticed) = of(world, object).and_then(|senses| world.get::<Noticed>(senses)) else {
        return Value::None;
    };
    let mind = noticed.0.borrow();
    let here = place(world, object).unwrap_or_default();
    // Who left the level is out of mind before the next look.
    let is_there = |known: &&Known| world.is_alive(known.who);
    let (at, who) = match sense {
        // The nearest of those in sight, else of those it lost.
        "seen" => {
            let rank = |known: &&Known| (!known.plain, known.at.distance_squared(here));
            let nearest = mind.seen.iter().filter(is_there).min_by(|a, b| {
                rank(a)
                    .partial_cmp(&rank(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            nearest.map(|known| (known.at, Some(known.who)))
        }
        "heard" => mind.heard.map(|(at, by, _)| (at, by)),
        "attacker" => {
            let attacker = mind.attacker.as_ref().filter(is_there);
            attacker.map(|known| (known.at, Some(known.who)))
        }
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
