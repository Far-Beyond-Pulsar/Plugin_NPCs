//! What an NPC does at what hour of the game's day, and where.
//!
//! A [`ScheduleComponent`] beside the NPC's controller writes the activity of
//! the hour and its place into two memory values of the behavior. The behavior
//! says what each activity is: branches with a condition on the value, which
//! take over when it changes and are taken up again after anything that came
//! between. The hour is the level's [`DayClockComponent`], which saved games
//! keep.
//!
//! Servers that share a world share its time. Each has a clock of its own that
//! goes on by itself. Of two clocks the one is right that was set more often,
//! and of two that were set as often the one that is further on
//! ([`Time::is_after`]). So all of them come to the same, a server that begins
//! or was away takes the time of the others, and one that is slow keeps up.

use std::sync::{Mutex, PoisonError};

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

/// Seconds between two times the NPCs are told the hour's activity, and other
/// servers the time.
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
    /// The day now. The first is 0, and one more begins at midnight.
    #[property(min = 0.0, step = 1.0)]
    pub day: u32,
    /// How often play set it, the day or how fast it goes.
    set: u64,
    /// The time as this clock left it, more exactly: short frames add less
    /// than `hour` can hold. `None`: it did not go yet.
    #[serde(skip)]
    left: Option<Time>,
    #[serde(skip)]
    told: f32,
    /// What other servers are told.
    #[serde(skip)]
    says: Option<Time>,
}

/// A time of the world, and how fast it passes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Time {
    set: u64,
    /// Hours since the first day began.
    hours: f64,
    minutes_per_day: f32,
}

impl Time {
    fn is_after(&self, other: &Self) -> bool {
        let order = self.set.cmp(&other.set);
        let order = order.then(self.hours.total_cmp(&other.hours));
        let rates = self.minutes_per_day.total_cmp(&other.minutes_per_day);
        order.then(rates).is_gt()
    }

    fn hour(&self) -> f64 {
        self.hours.rem_euclid(24.0)
    }

    fn day(&self) -> u32 {
        (self.hours / 24.0) as u32
    }

    fn to_bytes(self) -> Vec<u8> {
        let set = self.set.to_le_bytes();
        let hours = self.hours.to_le_bytes();
        let rate = self.minutes_per_day.to_le_bytes();
        [&set[..], &hours, &rate].concat()
    }

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (set, rest) = bytes.split_first_chunk()?;
        let (hours, rest) = rest.split_first_chunk()?;
        let time = Self {
            set: u64::from_le_bytes(*set),
            hours: f64::from_le_bytes(*hours),
            minutes_per_day: f32::from_le_bytes(rest.try_into().ok()?),
        };
        let is_time = |hours: f64| (0.0..MOST_HOURS).contains(&hours);
        (is_time(time.hours) && time.minutes_per_day.is_finite()).then_some(time)
    }
}

/// A day that takes longer stands still for all who play.
const MOST_MINUTES: f32 = 1e6;
/// As many as [`DayClockComponent::day`] can count.
const MOST_HOURS: f64 = u32::MAX as f64 * 24.0;

/// The hour of the level's clock (`pulsar_air::clock`).
pub fn hour(world: &World) -> Option<f32> {
    let mut clocks = attachments::enabled_components::<DayClockComponent>(world);
    clocks.next().map(|(_, _, clock)| clock.hour)
}

/// Set the level's clock, as its Set Hour does.
pub fn set_level_hour(world: &mut World, hour: f32) {
    let held = attachments::enabled_components::<DayClockComponent>(world)
        .map(|(instance, ..)| instance)
        .next();
    if let Some(mut clock) = held.and_then(|held| world.get_mut::<DayClockComponent>(held)) {
        clock.put(f64::from(hour));
    }
}

/// The newest time that another server told of, beside the world: it may come
/// before anything here asks for a clock.
#[derive(Default)]
struct Heard(Mutex<Option<Time>>);

fn heard(world: &World) -> Option<Time> {
    let heard = world.extension::<Heard>();
    *heard.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Take the time of another server of this world.
pub fn hear(world: &World, time: &[u8]) -> Result<(), String> {
    let time = Time::from_bytes(time).ok_or("it is no time of day")?;
    let heard = world.extension::<Heard>();
    let mut heard = heard.0.lock().unwrap_or_else(PoisonError::into_inner);
    if heard.is_none_or(|heard| time.is_after(&heard)) {
        *heard = Some(time);
    }
    Ok(())
}

/// The time here, for the other servers of this world.
pub fn now(world: &World) -> Option<Vec<u8>> {
    let mut clocks = attachments::enabled_components::<DayClockComponent>(world);
    clocks.next()?.2.says.map(Time::to_bytes)
}

impl Default for DayClockComponent {
    fn default() -> Self {
        Self {
            hour: 8.0,
            minutes_per_day: 24.0,
            day: 0,
            set: 0,
            left: None,
            told: 0.0,
            says: None,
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
        clock.put(hour);
        Ok(())
    }

    #[world_method(category = "NPCs|Schedule")]
    fn get_hour(world: &World, entity: Entity) -> Result<f64, String> {
        let clock = world
            .get::<DayClockComponent>(entity)
            .ok_or("it is not a day clock")?;
        Ok(f64::from(clock.hour))
    }

    /// The day now. The first is 0.
    #[world_method(category = "NPCs|Schedule")]
    fn get_day(world: &World, entity: Entity) -> Result<i64, String> {
        let clock = world
            .get::<DayClockComponent>(entity)
            .ok_or("it is not a day clock")?;
        Ok(i64::from(clock.day))
    }
}

impl DayClockComponent {
    /// Make it `hour` of the day.
    fn put(&mut self, hour: f64) {
        // Also one that did not go yet is set, and not only different.
        self.notice();
        self.hour = hour.rem_euclid(24.0) as f32;
        self.notice();
    }

    /// The time now. What someone set since the clock last went is noticed.
    fn notice(&mut self) -> Time {
        let shows = |time: &Time| {
            (time.hour() as f32, time.day()) == (self.hour, self.day)
                && time.minutes_per_day == self.minutes_per_day
        };
        if let Some(left) = self.left.filter(shows) {
            return left;
        }
        // The first look at it is what the level or a save has.
        if self.left.is_some() {
            self.set = self.set.saturating_add(1);
            self.told = 0.0;
        }
        #[expect(
            clippy::manual_clamp,
            reason = "`max` before `min`: then what is no number is 0"
        )]
        let (hour, minutes_per_day) = (
            self.hour.max(0.0).min(24.0),
            self.minutes_per_day.max(0.0).min(MOST_MINUTES),
        );
        let time = Time {
            set: self.set,
            hours: f64::from(self.day) * 24.0 + f64::from(hour),
            minutes_per_day,
        };
        self.show(time);
        time
    }

    fn show(&mut self, time: Time) {
        self.set = time.set;
        self.hour = time.hour() as f32;
        self.day = time.day();
        self.minutes_per_day = time.minutes_per_day;
        self.left = Some(time);
    }

    /// Go on by `seconds`, or to what another server `heard` of if that is
    /// after it.
    fn pass(&mut self, seconds: f32, heard: Option<Time>) {
        let mut time = self.notice();
        if time.minutes_per_day > 0.0 {
            time.hours += f64::from(seconds) * 24.0 / (f64::from(time.minutes_per_day) * 60.0);
        }
        if let Some(heard) = heard.filter(|heard| heard.is_after(&time)) {
            if heard.set != time.set {
                self.told = 0.0;
            }
            time = heard;
        }
        self.show(time);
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
    let heard = heard(world);
    let Some(mut held) = world.get_mut::<DayClockComponent>(clock) else {
        return;
    };
    held.pass(seconds, heard);
    let hour = held.hour;
    held.told -= seconds;
    let is_due = held.told <= 0.0;
    if is_due {
        held.told = TELL_EVERY;
        held.says = held.left;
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
        clock.pass(60.0, None);
        assert!((clock.hour - 9.0).abs() < 1e-4, "{}", clock.hour);
        assert_eq!((clock.day, clock.set), (0, 0));
        clock.hour = 23.5;
        clock.pass(60.0, None);
        assert!((clock.hour - 0.5).abs() < 1e-4, "{}", clock.hour);
        assert_eq!((clock.day, clock.set), (1, 1));
        clock.minutes_per_day = 0.0;
        clock.pass(600.0, None);
        assert!((clock.hour - 0.5).abs() < 1e-4);
        // In short frames, for a week of days.
        clock.minutes_per_day = 1.0;
        for _ in 0..7 * 60 * 60 {
            clock.pass(1.0 / 60.0, None);
        }
        assert!((clock.hour - 0.5).abs() < 0.01, "{}", clock.hour);
        assert_eq!((clock.day, clock.set), (8, 3));
        // What is no time of day is made one, once.
        (clock.hour, clock.minutes_per_day) = (f32::NAN, f32::NAN);
        clock.pass(1.0, None);
        clock.pass(1.0, None);
        assert_eq!((clock.hour, clock.minutes_per_day), (0.0, 0.0));
        assert_eq!(clock.set, 4);
    }

    /// Clocks of one world, each on its server, that hear of one another.
    fn meet(clocks: &mut [&mut DayClockComponent]) {
        let says: Vec<Time> = clocks.iter_mut().map(|clock| clock.notice()).collect();
        for said in says {
            let said = Time::from_bytes(&said.to_bytes()).expect("a time");
            for clock in clocks.iter_mut() {
                clock.pass(0.0, Some(said));
            }
        }
    }

    #[test]
    fn clocks_of_one_world_come_to_the_same_time() {
        let mut old = DayClockComponent::default();
        old.pass(5.0 * 60.0, None);
        // One that begins takes the time there is.
        let mut new = DayClockComponent::default();
        meet(&mut [&mut new, &mut old]);
        assert_eq!((new.hour, new.set), (old.hour, 0));
        assert!((new.hour - 13.0).abs() < 1e-3, "{}", new.hour);

        // What one is set to holds for both, also back in time.
        new.hour = 6.0;
        meet(&mut [&mut new, &mut old]);
        assert_eq!((new.hour, old.hour), (6.0, 6.0));
        old.minutes_per_day = 0.0;
        meet(&mut [&mut new, &mut old]);
        new.pass(100.0, None);
        assert_eq!((new.hour, new.minutes_per_day), (6.0, 0.0));

        // One comes back with what it saved long ago.
        let mut saved: DayClockComponent =
            serde_json::from_str(r#"{ "hour": 23.0, "day": 4, "set": 1 }"#).expect("a clock");
        meet(&mut [&mut saved, &mut old]);
        assert_eq!((saved.hour, saved.day, old.hour), (6.0, 0, 6.0));

        // Two are set at the same time.
        (new.hour, old.hour) = (20.0, 3.0);
        meet(&mut [&mut new, &mut old]);
        assert_eq!((new.hour, old.hour), (20.0, 20.0));
        assert_eq!(new.left, old.left);
    }

    #[test]
    fn what_is_no_time_is_not_heard() {
        let world = World::new();
        let time = |hours, minutes_per_day| {
            let set = 1;
            let time = Time {
                set,
                hours,
                minutes_per_day,
            };
            hear(&world, &time.to_bytes())
        };
        assert!(hear(&world, b"soon").is_err());
        assert!(time(f64::NAN, 24.0).is_err());
        assert!(time(-1.0, 24.0).is_err());
        assert!(time(1e30, 24.0).is_err());
        assert!(time(9.0, f32::INFINITY).is_err());
        assert_eq!(heard(&world), None);
        assert!(time(9.0, 24.0).is_ok() && time(8.0, 24.0).is_ok());
        assert_eq!(heard(&world).map(|time| time.hours), Some(9.0));
    }
}
