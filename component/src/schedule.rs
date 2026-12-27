//! What an NPC does at what hour of the game's day, and where.
//!
//! A [`ScheduleComponent`] beside the NPC's controller writes the activity of
//! the hour and its place into two memory values of the behavior. The behavior
//! says what each activity is: branches with a condition on the value, which
//! take over when it changes and are taken up again after anything that came
//! between. The hour is the level's [`DayClockComponent`], which saved games
//! keep.

use engine_class_derive::{engine_class, world_component};
use npcs_behavior::tree::Value;
use pulsar_class::replication::has_authority;
use pulsar_reflection::{ReflectError, ReflectResult, pulsar_type};
use pulsar_scene_model::attachments;
use pulsar_scene_model::world_ext::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::controller::{self, AiControllerComponent, Brain};
use crate::spawner::find_object;

pub const SCHEDULE_CLASS_NAME: &str = "ScheduleComponent";
pub const DAY_CLOCK_CLASS_NAME: &str = "DayClockComponent";

/// Seconds between two times the NPCs are told the hour's activity.
const TELL_EVERY: f32 = 0.5;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleEntry {
    /// The hour it begins, 0 to 24. 13.5 is half past one.
    pub at: f32,
    /// What it does: what the behavior's conditions ask for.
    pub activity: String,
    /// Where: an object's id or name. Empty: nowhere in particular.
    pub place: String,
}

fn write_entry(entry: &ScheduleEntry) -> ReflectResult<Json> {
    serde_json::to_value(entry)
        .map_err(|error| ReflectError::SerializationFailed(error.to_string()))
}

fn read_entry(json: Json) -> ReflectResult<ScheduleEntry> {
    serde_json::from_value(json)
        .map_err(|error| ReflectError::DeserializationFailed(error.to_string()))
}

#[pulsar_type(serialize_json_with = write_entry, deserialize_json_with = read_entry)]
pub type RegisteredScheduleEntry = ScheduleEntry;

/// An NPC's day.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct ScheduleComponent {
    /// In any order. Each lasts until the next begins, the last until the
    /// first of the next day.
    #[property]
    pub entries: Vec<ScheduleEntry>,
    /// The memory value, text, that gets the activity.
    #[property]
    pub activity_value: String,
    /// The memory value, an object, that gets the place.
    #[property]
    pub place_value: String,
}

impl Default for ScheduleComponent {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            activity_value: "Activity".into(),
            place_value: "Place".into(),
        }
    }
}

#[world_component]
impl ScheduleComponent {}

impl ScheduleComponent {
    /// What holds at `hour`.
    pub fn at(&self, hour: f32) -> Option<&ScheduleEntry> {
        let by_hour = |a: &&ScheduleEntry, b: &&ScheduleEntry| a.at.total_cmp(&b.at);
        let begun = self.entries.iter().filter(|entry| entry.at <= hour);
        begun
            .max_by(by_hour)
            .or_else(|| self.entries.iter().max_by(by_hour))
    }
}

/// The level's time of day. Without one, a level with schedules gets one.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct DayClockComponent {
    /// The hour now, 0 to 24.
    #[property(min = 0.0, max = 24.0, step = 0.25)]
    pub hour: f32,
    /// Minutes of play that a whole day takes. 0 stands still.
    #[property(min = 0.0, max = 1440.0, step = 1.0)]
    pub minutes_per_day: f32,
    /// The hour more exactly: short frames add less than `hour` can hold.
    #[serde(skip)]
    exact: f64,
    #[serde(skip)]
    told: f32,
}

impl Default for DayClockComponent {
    fn default() -> Self {
        Self {
            hour: 8.0,
            minutes_per_day: 24.0,
            exact: 8.0,
            told: 0.0,
        }
    }
}

#[world_component]
impl DayClockComponent {}

#[pulsar_scenedb::component_methods]
impl DayClockComponent {
    /// Make it this hour of the day.
    #[world_method(category = "NPCs|Schedule")]
    fn set_hour(world: &mut World, entity: Entity, hour: f64) -> Result<(), String> {
        let mut clock = world
            .get_mut::<DayClockComponent>(entity)
            .ok_or("it is not a day clock")?;
        clock.hour = hour.rem_euclid(24.0) as f32;
        clock.told = 0.0;
        Ok(())
    }

    #[world_method(category = "NPCs|Schedule")]
    fn get_hour(world: &World, entity: Entity) -> Result<f64, String> {
        let clock = world
            .get::<DayClockComponent>(entity)
            .ok_or("it is not a day clock")?;
        Ok(f64::from(clock.hour))
    }
}

impl DayClockComponent {
    fn pass(&mut self, seconds: f32) {
        // Someone set the hour.
        if self.exact as f32 != self.hour {
            self.exact = f64::from(self.hour);
        }
        if self.minutes_per_day > 0.0 {
            let hours = f64::from(seconds) * 24.0 / (f64::from(self.minutes_per_day) * 60.0);
            self.exact = (self.exact + hours).rem_euclid(24.0);
            self.hour = self.exact as f32;
        }
    }
}

fn clock(world: &mut World) -> Option<Entity> {
    let held = attachments::enabled_components::<DayClockComponent>(world)
        .map(|(instance, ..)| instance)
        .next();
    held.or_else(|| {
        let object = world.spawn_object(SpawnObject::new("Day clock")).ok()?;
        attach_value(world, object, DayClockComponent::default()).ok()
    })
}

/// Pass the time and tell the NPCs with a schedule what it is time for. Call
/// it once a frame, before they decide.
pub fn run(world: &mut World, seconds: f32) {
    if !has_authority(world) {
        return;
    }
    let scheduled = attachments::enabled_components::<ScheduleComponent>(world)
        .next()
        .is_some();
    let has_clock = attachments::enabled_components::<DayClockComponent>(world)
        .next()
        .is_some();
    if !scheduled && !has_clock {
        return;
    }
    let Some(clock) = clock(world) else {
        return;
    };
    let Some(mut held) = world.get_mut::<DayClockComponent>(clock) else {
        return;
    };
    held.pass(seconds);
    let hour = held.hour;
    held.told -= seconds;
    let is_due = held.told <= 0.0;
    if is_due {
        held.told = TELL_EVERY;
    }
    drop(held);
    if is_due && scheduled {
        tell(world, hour);
    }
}

fn tell(world: &mut World, hour: f32) {
    profiling::profile_scope!("NPCs::Schedules");
    let now: Vec<(Entity, String, String, ScheduleEntry)> =
        attachments::enabled_components::<ScheduleComponent>(world)
            .filter_map(|(_, npc, schedule)| {
                let entry = schedule.at(hour)?.clone();
                let (activity, place) = (&schedule.activity_value, &schedule.place_value);
                Some((npc, activity.clone(), place.clone(), entry))
            })
            .collect();
    for (npc, activity, place, entry) in now {
        let controllers: Vec<Entity> =
            attachments::enabled_components_of::<AiControllerComponent>(world, npc)
                .into_iter()
                .map(|(instance, _)| instance)
                // One that has not begun is told when it has.
                .filter(|&instance| {
                    let brain = world.get::<Brain>(instance);
                    brain.is_some_and(|brain| brain.runner.is_some())
                })
                .collect();
        if controllers.is_empty() {
            continue;
        }
        let at = find_object(world, &entry.place)
            .map_or(Value::None, |object| Value::Object(object.bits()));
        for instance in controllers {
            // A behavior need not remember both.
            for (name, value) in [
                (&activity, Value::Text(entry.activity.clone())),
                (&place, at.clone()),
            ] {
                if let Err(why) = controller::remember(world, instance, name.clone(), value) {
                    tracing::trace!("a schedule: {why}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_entry_lasts_until_the_next_and_over_midnight() {
        let entry = |at, activity: &str| ScheduleEntry {
            at,
            activity: activity.into(),
            place: String::new(),
        };
        let schedule = ScheduleComponent {
            entries: vec![entry(18.0, "home"), entry(8.0, "work"), entry(12.0, "eat")],
            ..ScheduleComponent::default()
        };
        let at = |hour| schedule.at(hour).map(|entry| entry.activity.as_str());
        assert_eq!(at(8.0), Some("work"));
        assert_eq!(at(13.0), Some("eat"));
        assert_eq!(at(23.0), Some("home"));
        assert_eq!(at(3.0), Some("home"), "since the day before");
        assert!(ScheduleComponent::default().at(3.0).is_none());
    }

    #[test]
    fn the_day_passes_and_can_be_set() {
        let mut clock = DayClockComponent::default();
        clock.pass(60.0);
        assert!((clock.hour - 9.0).abs() < 1e-4, "{}", clock.hour);
        clock.hour = 23.5;
        clock.pass(60.0);
        assert!((clock.hour - 0.5).abs() < 1e-4, "{}", clock.hour);
        clock.minutes_per_day = 0.0;
        clock.pass(600.0);
        assert!((clock.hour - 0.5).abs() < 1e-4);
    }
}
