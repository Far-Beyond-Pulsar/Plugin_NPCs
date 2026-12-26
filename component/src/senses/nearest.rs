//! The `nearest` sense: the closest object with a component of a class.
//!
//! It does not look or listen, so walls hide nothing from it, but it passes
//! over what the NPC cannot walk to. It needs no [`SensesComponent`]: what it
//! looks for is named by the behavior's memory, not by the NPC.
//!
//! [`SensesComponent`]: super::SensesComponent

use std::collections::HashMap;

use glam::{DVec2, DVec3};
use npcs_behavior::document::ValueType;
use npcs_behavior::tree::{Near, Value};
use npcs_nav::squares::Squares;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{ChangeCursor, ChangeRead, Entity, World};
use pulsar_world_registry::component_id_for_class;

use super::place;
use crate::agent::NavAgentComponent;
use crate::navigation::Navigation;

/// Seconds between two searches for one NPC, and between two looks at which
/// objects of a class there are and where.
pub const EVERY: f64 = 0.5;
/// Metres another has to be nearer than the one it has, to be taken instead.
const CLEARLY: f64 = 2.0;
/// Of those in range, the nearest of these it can walk to.
const TRIED: usize = 8;
/// How far off the navmesh an object may stand and still be walked to.
const BESIDE: f64 = 2.0;
/// Seconds a class is kept that nothing asked for.
const UNASKED: f64 = 30.0;

/// The objects of each class that was asked for, by where they are.
#[derive(Default)]
pub struct Index {
    classes: HashMap<String, Class>,
}

#[derive(Default)]
struct Class {
    cursor: Option<ChangeCursor>,
    /// The components' entities.
    instances: Vec<Entity>,
    /// Their objects and where they are, as `squares` numbers them.
    objects: Vec<(Entity, DVec3)>,
    squares: Squares<u32, 16>,
    refreshed: Option<f64>,
    asked: f64,
}

/// Who asks.
pub struct Seeker<'w> {
    pub object: Entity,
    at: DVec3,
    /// To ask whether it can walk there; without an agent or a navmesh it is
    /// taken that it can.
    walks: Option<(&'w Navigation, &'w NavAgentComponent)>,
}

impl<'w> Seeker<'w> {
    pub fn new(
        world: &'w World,
        navigation: Option<&'w Navigation>,
        object: Entity,
    ) -> Option<Self> {
        let at = place(world, object)?;
        let agent = attachments::enabled_components_of::<NavAgentComponent>(world, object);
        let walks = navigation.zip(agent.into_iter().next().map(|(_, agent)| agent));
        Some(Self { object, at, walks })
    }

    fn can_reach(&self, to: DVec3) -> bool {
        let Some((navigation, agent)) = self.walks else {
            return true;
        };
        let Some(body) = navigation.body_at(&agent.body, self.at) else {
            return true;
        };
        let rise = BESIDE.max(f64::from(body.body.height));
        // Off the ground itself, or with the ground still to come: not known.
        let Some(from) = body.nearest(self.at, BESIDE, rise) else {
            return true;
        };
        body.nearest(to, BESIDE, rise)
            .is_some_and(|to| body.mesh.is_joined(from, to))
    }
}

/// What was found, and where.
pub type Found = Option<(Entity, DVec3)>;

impl Index {
    /// Bring the objects of `class` up to date, if it is time to.
    pub fn refresh(&mut self, world: &World, class: &str, clock: f64) {
        let known = self.classes.entry(class.to_owned()).or_default();
        known.asked = clock;
        // The clock starts again when the level does.
        if known
            .refreshed
            .is_some_and(|at| (at..at + EVERY).contains(&clock))
        {
            return;
        }
        known.refreshed = Some(clock);
        known.refresh(world, class);
    }

    /// Forget the classes nobody asks for any more.
    pub fn forget_unasked(&mut self, clock: f64) {
        self.classes
            .retain(|_, class| clock - class.asked < UNASKED);
    }

    /// The nearest object of `near` to `seeker` that it can walk to. `had` is
    /// the one it has, which it keeps unless another is clearly nearer.
    ///
    /// The class has to have been [refreshed](Self::refresh).
    pub fn find(&self, seeker: &Seeker, near: &Near, had: Option<Entity>) -> Found {
        let class = self.classes.get(&near.class)?;
        // The nearest few, closest first.
        let mut best: Vec<(f64, Entity, DVec3)> = Vec::with_capacity(TRIED + 1);
        let within = near.within * near.within;
        class.squares.near(
            DVec2::new(seeker.at.x, seeker.at.z),
            near.within,
            |held, _| {
                let (object, at) = class.objects[held.what as usize];
                let away = at.distance_squared(seeker.at);
                if object != seeker.object && away <= within {
                    let place = best.partition_point(|&(other, ..)| other <= away);
                    if place < TRIED {
                        best.insert(place, (away, object, at));
                        best.truncate(TRIED);
                    }
                }
                // Across the ground is never farther than through the air.
                match best.get(TRIED - 1) {
                    Some(&(farthest, ..)) => farthest,
                    None => within,
                }
            },
        );
        let (away, object, at) = best
            .iter()
            .copied()
            .find(|&(.., at)| seeker.can_reach(at))?;
        let kept = had.filter(|&had| had != object).and_then(|had| {
            let &(_, there) = class.objects.iter().find(|&&(object, _)| object == had)?;
            let far = there.distance(seeker.at);
            (far <= near.within && far < away.sqrt() + CLEARLY && seeker.can_reach(there))
                .then_some((had, there))
        });
        kept.or(Some((object, at)))
    }
}

impl Class {
    fn refresh(&mut self, world: &World, class: &str) {
        let Some(id) = component_id_for_class(class) else {
            self.instances.clear();
            self.objects.clear();
            self.squares = Squares::default();
            return;
        };
        let is_one = |instance: Entity| {
            attachments::meta(world, instance).is_some_and(|meta| meta.class_name == class)
        };
        let mut changes = Vec::new();
        let known = self.cursor.as_mut().is_some_and(|cursor| {
            world.read_changes(cursor, &mut changes) != ChangeRead::Overflowed
        });
        if known {
            self.instances
                .extend(changes.iter().map(|change| change.entity));
        } else {
            self.cursor = Some(world.open_change_cursor_id(id));
            let all = world.query::<&attachments::ComponentMeta>();
            self.instances = all
                .filter(|(_, meta)| meta.class_name == class)
                .map(|(instance, _)| instance)
                .collect();
        }
        self.instances.sort_unstable_by_key(|entity| entity.bits());
        self.instances.dedup();
        // Gone, or something else now.
        self.instances
            .retain(|&instance| world.is_alive(instance) && is_one(instance));
        self.objects = self
            .instances
            .iter()
            .filter_map(|&instance| {
                let object = attachments::owner_of(world, instance)?;
                Some((object, place(world, object)?))
            })
            .collect();
        let places: Vec<(DVec2, u32)> = self
            .objects
            .iter()
            .enumerate()
            .map(|(n, (_, at))| (DVec2::new(at.x, at.z), n as u32))
            .collect();
        self.squares = Squares::new(&places);
    }
}

/// What a memory value of `value_type` holds for `found`.
pub fn value(found: Found, value_type: ValueType) -> Value {
    match (value_type, found) {
        (ValueType::YesNo, found) => Value::YesNo(found.is_some()),
        (ValueType::Object, Some((object, _))) => Value::Object(object.bits()),
        (ValueType::Position, Some((_, at))) => Value::Position(at.to_array()),
        _ => Value::None,
    }
}
