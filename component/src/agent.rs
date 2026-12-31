//! Moving an object to where it is sent: along the navmesh, or through open
//! space ([`afloat`]).
//!
//! [`move_to`] says where to; [`drive`], once a frame, finds the way, keeps
//! agents out of each other's way and moves them: a character by asking it to
//! walk, anything else by moving its object over the ground.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use atomic_refcell::{AtomicRefCell, AtomicRefMut};
use character_api::Character;
use engine_class_derive::{engine_class, world_component};
use glam::{DVec2, DVec3, Vec3};
use npcs_nav::avoid::{Mover, patience};
use npcs_nav::crowd::{Ask, Crowd, OnBall, One, Steered};
use npcs_nav::current;
use npcs_nav::tile::SWUM;
use npcs_nav::walk::{Onward, Route, WALL};
use npcs_nav::water::FLOATS;
use npcs_nav::{Navmesh, PathProblem, Place, Search, TileKey};
use physics_api::character::CharacterController;
use pulsar_class::replication::{Copied, Replicated, has_authority};
use pulsar_events::gamma::{DynValue, EventDescriptor, FieldType};
use pulsar_liquids::Liquids;
use pulsar_reflection::Reflectable;
use pulsar_scene_model::attachments::{self, ComponentAttachments, ComponentMeta, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::{
    local_for_entity, world_matrix_of, world_transform_of, write_transforms,
};
use pulsar_scene_model::motion::Course;
use pulsar_scene_model::{Parent, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Placement;
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use pulsar_world_registry::{ComponentEventRegistration, queue_component_event};
use rayon::iter::{IndexedParallelIterator, IntoParallelRefMutIterator, ParallelIterator};
use rayon::slice::ParallelSliceMut;
use serde::{Deserialize, Serialize};

use crate::budget::Part;
use crate::components::{NAV_LINK_CLASS_NAME, NavLinkComponent};
use crate::navigation::{self, Navigation, REACH};
pub use crate::open::Movement;
use crate::planets::{Ground, LEVEL};
use crate::tasks;
use bed::Beds;
use search::{LOOK_AGAIN, Shared, search};
use turns::{Pass, Pause, Seen, Slot, Turns};

mod afloat;
mod bed;
mod driven;
mod post;
mod search;
mod turns;

pub const NAV_AGENT_CLASS_NAME: &str = "NavAgentComponent";
const CHARACTER: &str = Character::CLASS;

/// How far a followed object moves before the way to it is looked for again.
const FOLLOW: f64 = 0.5;
/// Seconds of getting nowhere before giving up.
const GIVE_UP: f32 = 8.0;
/// The same among others who are also going somewhere: a queue at a door moves
/// on, and one that gives up in it closes the door for all.
const GIVE_UP_IN_A_CROWD: f32 = 60.0;
/// Seconds between looking for characters that are not agents.
const LOOK_AROUND: f32 = 0.5;
/// Seconds an agent keeps to what it chose, on its way and among others:
/// people do not react faster, and it is most of what an agent costs.
const REACT: f64 = 0.05;
/// Seconds of its way that an agent tells its animation.
const TOLD: f64 = 4.0;
/// Metres that a surface may be from where the navmesh has it until that is
/// built again, metres a second that a swimmer follows it with, and how far
/// down there may be ground when all of the water goes.
const WAVES: f64 = 1.0;
const SINKS: f64 = 4.0;
const DRAINED: f64 = 100.0;
/// The slowest it goes on its way, m/s, unless its speed is less.
const SLOWEST: f64 = 0.3;
/// Agents that one core takes at a time.
const TOGETHER: usize = 256;

/// The way of a body that another plugin moves: a vehicle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum MoverPath {
    /// Along the navmesh of its body type, round what is in the way.
    #[default]
    Navmesh,
    /// In a line to the goal. Needs no navmesh, and goes into whatever
    /// stands between.
    Straight,
    /// Through the air, over and round what is in the way, for a body that
    /// flies. Needs no navmesh.
    Open,
}

/// Walks its object along the navmesh, or flies or swims it, to wherever Move
/// To or Follow sends it. It works without a behavior: a pet, a cart, click to move.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavAgentComponent {
    /// Who it is: a body from the project's navigation types. Empty: the
    /// first one.
    #[property]
    pub body: String,
    /// Whether it walks, flies or swims. One that flies or swims needs no
    /// navmesh and has no Character.
    #[property]
    pub movement: Movement,
    /// Metres per second.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub walk_speed: f32,
    /// Metres per second while `running`.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub run_speed: f32,
    #[property]
    pub running: bool,
    /// Metres per second where it walks into water too deep to stand in and
    /// swims, running or not.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub swim_speed: f32,
    /// How fast it gets to its speed, to a stop and to another direction,
    /// metres per second squared. A character does at its own rate.
    #[property(min = 0.1, max = 1000.0, step = 0.5)]
    pub acceleration: f32,
    /// How near counts as there, metres.
    #[property(min = 0.05, max = 100.0, step = 0.05)]
    pub stop_within: f32,
    /// Steps out of the way of others, and expects the same of them.
    #[property]
    pub avoids_others: bool,
    /// Degrees per second it turns to face where it goes. A character turns
    /// at its own rate.
    #[property(min = 0.0, max = 3600.0, step = 10.0)]
    pub turn_rate: f32,
    /// Degrees its nose goes up and down with its way when it flies or swims.
    /// 0: it stays level.
    #[property(min = 0.0, max = 89.0, step = 5.0)]
    pub leans: f32,
    /// Goes back to where it stood when it has nowhere to go and others have
    /// pushed it from there.
    #[property]
    pub returns_to_place: bool,
    /// The way of an object that another plugin moves, such as a vehicle. Its body
    /// type should be one wide enough for it. Others do not look at
    /// this.
    #[property]
    pub mover_path: MoverPath,
}

impl Default for NavAgentComponent {
    fn default() -> Self {
        Self {
            body: String::new(),
            movement: Movement::Walking,
            walk_speed: 1.6,
            run_speed: 4.5,
            running: false,
            swim_speed: 1.0,
            acceleration: 20.0,
            stop_within: 0.3,
            avoids_others: true,
            turn_rate: 540.0,
            leans: 30.0,
            returns_to_place: false,
            mover_path: MoverPath::Navmesh,
        }
    }
}

#[world_component]
impl NavAgentComponent {
    fn speed(&self, runs: bool) -> f32 {
        let speed = if runs {
            self.run_speed
        } else {
            self.walk_speed
        };
        speed.max(0.0)
    }

    /// Metres per second that it goes at now.
    fn pace(&self, going: &Going) -> f32 {
        if going.swims {
            self.swim_speed.max(0.0)
        } else {
            self.speed(going.trip.running.unwrap_or(self.running))
        }
    }
}

#[pulsar_scenedb::component_methods]
impl NavAgentComponent {
    /// Walk to `position`. `Arrived` or `Could Not Reach` says how it ended.
    #[world_method(category = "NPCs")]
    fn move_to(world: &mut World, entity: Entity, position: Vec3) -> Result<(), String> {
        move_to(world, entity, Goal::Point(position.as_dvec3()))
    }

    /// Walk to an object, and after it when it moves.
    #[world_method(category = "NPCs")]
    fn follow(world: &mut World, entity: Entity, target: Entity) -> Result<(), String> {
        move_to(
            world,
            entity,
            Goal::Object(attachments::object_of(world, target)),
        )
    }

    /// Stand still. No event says so.
    #[world_method(category = "NPCs")]
    fn stop_moving(world: &mut World, entity: Entity) -> Result<(), String> {
        stop(world, entity);
        Ok(())
    }

    #[world_method(category = "NPCs")]
    fn is_moving(world: &World, entity: Entity) -> Result<bool, String> {
        Ok(status(world, entity) == Status::Moving)
    }

    /// Whether it is in water too deep to stand in.
    #[world_method(category = "NPCs")]
    fn is_swimming(world: &World, entity: Entity) -> Result<bool, String> {
        Ok(swims(world, entity))
    }
}

// ── Events ──────────────────────────────────────────────────────────────────

const ARRIVED: &str = "NavAgentComponent.arrived";
const COULD_NOT_REACH: &str = "NavAgentComponent.could_not_reach";
const STARTED_SWIMMING: &str = "NavAgentComponent.started_swimming";
const STOPPED_SWIMMING: &str = "NavAgentComponent.stopped_swimming";
const LINK_USED: &str = "NavLinkComponent.used";
const LINK_WAITING: &str = "NavLinkComponent.waiting";

fn event(name: &str, fields: &[(&'static str, FieldType)]) -> EventDescriptor {
    EventDescriptor::dynamic(name, fields.iter().cloned())
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_AGENT_CLASS_NAME,
        descriptor: || event(ARRIVED, &[]),
        declaration: || EventDecl { name: ARRIVED.into(), fields: Vec::new() },
    }
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_AGENT_CLASS_NAME,
        descriptor: || event(STARTED_SWIMMING, &[]),
        declaration: || EventDecl { name: STARTED_SWIMMING.into(), fields: Vec::new() },
    }
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_AGENT_CLASS_NAME,
        descriptor: || event(STOPPED_SWIMMING, &[]),
        declaration: || EventDecl { name: STOPPED_SWIMMING.into(), fields: Vec::new() },
    }
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_AGENT_CLASS_NAME,
        descriptor: || event(COULD_NOT_REACH, &[("reason", FieldType::Str)]),
        declaration: || EventDecl {
            name: COULD_NOT_REACH.into(),
            fields: vec![EventField::new("reason", Type::Str)],
        },
    }
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_LINK_CLASS_NAME,
        descriptor: || event(LINK_USED, &[("by", FieldType::U64)]),
        declaration: || EventDecl {
            name: LINK_USED.into(),
            fields: vec![EventField::new("by", Type::Entity)],
        },
    }
}

pulsar_world_registry::inventory::submit! {
    ComponentEventRegistration {
        class_name: NAV_LINK_CLASS_NAME,
        descriptor: || event(LINK_WAITING, &[("by", FieldType::U64)]),
        declaration: || EventDecl {
            name: LINK_WAITING.into(),
            fields: vec![EventField::new("by", Type::Entity)],
        },
    }
}

// ── Going somewhere ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    Point(DVec3),
    Object(Entity),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Moving,
    Arrived,
    /// Why, for whoever made the level.
    Failed(String),
}

/// On its way across a gap, in the space of its ground.
struct Crossing {
    from: DVec3,
    to: DVec3,
    /// From 0 to 1.
    done: f64,
    /// Seconds it takes; 0 for as long as walking it would.
    takes: f64,
}

/// What an agent is doing, on its component's entity. A frame's work on it
/// is shared between the cores, each with the agents it has borrowed.
#[derive(Default)]
struct OnItsWay(AtomicRefCell<Going>);

/// Its places are in the space of its ground ([`Ground`]).
#[derive(Default)]
struct Going {
    goal: Option<Goal>,
    /// Where on its ground a goal is that is a point.
    point: Option<DVec3>,
    /// The number of its navmesh.
    body: Option<usize>,
    /// What there is to know besides of one that is on a planet.
    round: Option<Box<Round>>,
    trip: Trip,
    status: Status,
    route: Option<Route>,
    search: Option<Box<Search>>,
    /// The route leads where it was sent before: nothing has looked whether it
    /// leads where it is sent now as well. Its end is no arrival.
    is_old_way: bool,
    /// Where the way being walked, or looked for, leads.
    aim: DVec3,
    /// How much further beside its way the navmesh is loaded, since a way ended
    /// short ([`Navigation::look_further`]).
    wide: u8,
    /// That is not the goal, but as far on the way there as there is ground.
    is_stage: bool,
    /// Seconds since the last search began, and the navmesh it was in.
    since: f32,
    revision: u64,
    place: Option<Place>,
    /// Height of the object's origin over the ground.
    lift: f64,
    /// It swims, and how much higher than that it is while it does: the
    /// surface is not always where it was when the navmesh was built.
    swims: bool,
    bob: f64,
    /// How far the waves lift it over where the water is at rest, which is where the
    /// navmesh has it.
    rides: f64,
    /// The bed under it, once the surface was lower than there.
    bed: Option<bed::Bed>,
    before: Option<DVec3>,
    /// How fast it got on, and how much of that was its own.
    went: DVec2,
    velocity: DVec2,
    /// See [`patience`], and how long that has been running out.
    slow: f64,
    stuck: f32,
    /// The velocity it wanted and the one it chose, and for how long it has
    /// kept them.
    wanted: DVec2,
    chosen: DVec2,
    kept: f64,
    /// How it is to be pushed off those it touches, besides, and how far
    /// that got it, metres a second: no speed of its own.
    shove: DVec2,
    shoved: DVec2,
    /// The velocity it was last moved with, on its way to the chosen one.
    pace: DVec2,
    crossing: Option<Crossing>,
    /// The shut link it waits at.
    waits_at: Option<u64>,
    /// Stands where its way led, or with others who do.
    stands: bool,
    /// Where it stood when it last had nowhere to go, how long it has been
    /// off it, and whether it is walking back ([`post`]).
    post: Option<DVec3>,
    away: f32,
    returning: bool,
    /// Whoever asked has been told how it ended.
    reported: bool,
    /// Its object walks by itself. Looked up now and then.
    is_character: bool,
    /// Another plugin moves its object ([`driven`]), along this way.
    driven: bool,
    plan: Option<Box<driven::Plan>>,
    /// It flies or swims.
    afloat: Option<Box<afloat::Afloat>>,
}

/// Someone on a planet.
struct Round {
    ground: Ground,
    /// Where its object was last, in the world, and where the planet was when
    /// it came there: until it moves by itself it stands on it as it did.
    world: DVec3,
    then: Placement,
}

impl Going {
    /// It is on the navmesh number `body` now. What it knew was of another.
    fn change_ground(&mut self, body: Option<usize>) {
        let before = self.body;
        self.body = body.or(before);
        if before.is_none() || self.body == before {
            return;
        }
        (self.place, self.before, self.point) = (None, None, None);
        self.post = None;
        (self.route, self.search, self.crossing) = (None, None, None);
        self.waits_at = None;
        (self.since, self.stands, self.is_stage) = (LOOK_AGAIN, false, false);
        (self.wanted, self.chosen, self.pace) = (DVec2::ZERO, DVec2::ZERO, DVec2::ZERO);
        (self.shove, self.shoved) = (DVec2::ZERO, DVec2::ZERO);
    }

    /// How high its object is over its place on the navmesh.
    fn raised(&self) -> f64 {
        self.lift + self.bob
    }

    /// What it knows of ways over the ground at `from` holds at `to`.
    fn turn(&mut self, ground: &Ground, from: Place, to: Place) {
        if ground.planet.is_some() {
            for way in [
                &mut self.wanted,
                &mut self.chosen,
                &mut self.pace,
                &mut self.shove,
                &mut self.shoved,
            ] {
                *way = ground.grid.turned(from.point, to.point, *way);
            }
        }
    }

    fn end(&mut self, status: Status) {
        // A walk back to its place leaves what was last said of it.
        if !std::mem::take(&mut self.returning) {
            self.status = status;
        }
        (self.goal, self.route, self.search, self.crossing) = (None, None, None, None);
        (self.slow, self.stuck) = (0.0, 0.0);
        self.waits_at = None;
        self.plan = None;
    }
}

/// How to go somewhere, this once; what is `None` is as the agent is set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Trip {
    pub running: Option<bool>,
    pub stop_within: Option<f32>,
}

/// Send the agent of component `instance` to `goal`.
pub fn move_to(world: &mut World, instance: Entity, goal: Goal) -> Result<(), String> {
    travel(world, instance, goal, Trip::default())
}

/// Have the players near the NPC whose component `instance` is see it in a
/// multiplayer game, without a component that says so.
pub(crate) fn show_to_players(world: &mut World, instance: Entity) {
    if let Some(npc) = attachments::owner_of(world, instance) {
        world.insert(npc, Replicated);
    }
}

/// Whether this game decides what `npc` does: it is not a copy of one across
/// the edge that another server has.
pub(crate) fn is_own(world: &World, npc: Entity) -> bool {
    world.get::<Copied>(npc).is_none()
}

pub fn travel(world: &mut World, instance: Entity, goal: Goal, trip: Trip) -> Result<(), String> {
    if world.get::<NavAgentComponent>(instance).is_none() {
        return Err(format!("{NAV_AGENT_CLASS_NAME} is missing"));
    }
    if matches!(goal, Goal::Point(point) if !point.is_finite()) {
        return Err("the position is not a number".into());
    }
    let start = |going: &mut Going| {
        going.trip = trip;
        // Asked again for the same thing, as scripts do every frame.
        if going.goal != Some(goal) || going.returning {
            (going.post, going.returning) = (None, false);
            // The old way is walked until the new one is found.
            (going.goal, going.status, going.search) = (Some(goal), Status::Moving, None);
            (going.point, going.is_stage, going.wide) = (None, false, 0);
            going.is_old_way = going.route.is_some();
            going.plan = None;
            (going.since, going.stuck) = (LOOK_AGAIN, 0.0);
            (going.revision, going.reported, going.stands) = (0, false, false);
        }
    };
    if world.get::<OnItsWay>(instance).is_none() {
        world.insert(instance, OnItsWay::default());
        show_to_players(world, instance);
    }
    if let Some(going) = world.get::<OnItsWay>(instance) {
        start(&mut going.0.borrow_mut());
    }
    Ok(())
}

pub fn stop(world: &mut World, instance: Entity) {
    if let Some(going) = world.get::<OnItsWay>(instance) {
        let mut going = going.0.borrow_mut();
        // Stopped on its way, its place is where it stops.
        if going.returning || going.status == Status::Moving {
            (going.post, going.returning) = (None, false);
        }
        going.end(Status::Idle);
        going.stands = false;
    }
}

pub fn status(world: &World, instance: Entity) -> Status {
    world
        .get::<OnItsWay>(instance)
        .map(|going| going.0.borrow().status.clone())
        .unwrap_or_default()
}

/// Whether the agent of `instance` is in water too deep to stand in.
pub fn swims(world: &World, instance: Entity) -> bool {
    let agent = world.get::<NavAgentComponent>(instance);
    let going = world.get::<OnItsWay>(instance);
    agent.is_some_and(|agent| agent.movement == Movement::Swimming)
        || going.is_some_and(|going| going.0.borrow().swims)
}

pub(crate) fn is_moving(world: &World, instance: Entity) -> bool {
    let going = world.get::<OnItsWay>(instance);
    going.is_some_and(|going| going.0.borrow().status == Status::Moving)
}

/// The points ahead of the agent of `instance`, for whoever draws them.
pub fn ahead(world: &World, instance: Entity) -> Vec<DVec3> {
    let Some(going) = world.get::<OnItsWay>(instance) else {
        return Vec::new();
    };
    let going = going.0.borrow();
    if let Some(plan) = &going.plan {
        return plan.way.ahead().to_vec();
    }
    if let Some(afloat) = going.afloat.as_ref().filter(|_| going.goal.is_some()) {
        return afloat.ahead();
    }
    let ahead = going.route.iter().flat_map(Route::ahead);
    ahead.map(|to| going.to_world(to)).collect()
}

/// Where on `ground`, which it is on, the agent of `instance` is going.
pub(crate) fn goal_on(world: &World, instance: Entity, ground: &Ground) -> Option<DVec3> {
    let going = world.get::<OnItsWay>(instance)?.0.borrow();
    match going.goal? {
        Goal::Point(point) => Some(going.point.unwrap_or_else(|| ground.to_space(point))),
        Goal::Object(object) => position(world, object).map(|at| ground.to_space(at)),
    }
}

/// The same, with how much further beside its way tiles are wanted.
pub(crate) fn way_of(world: &World, instance: Entity, ground: &Ground) -> Option<(DVec3, u8)> {
    let goal = goal_on(world, instance, ground)?;
    let wide = world.get::<OnItsWay>(instance)?.0.borrow().wide;
    Some((goal, wide))
}

/// What the agents of a level keep from one frame to the next, together.
#[derive(Default)]
pub(crate) struct Together {
    turns: Turns,
    shared: Shared,
    others: Others,
}

/// The characters that nothing here moves, players first of all.
struct Others {
    since: f32,
    /// Each with where it was: on which planet, and in the space of that.
    seen: HashMap<Entity, Option<(Option<u32>, DVec3)>>,
}

impl Default for Others {
    fn default() -> Self {
        Self {
            since: LOOK_AROUND,
            seen: HashMap::new(),
        }
    }
}

struct Walker<'w> {
    /// Its number among all agents.
    who: usize,
    /// Since its last turn, and since it moved last.
    seconds: f64,
    still: f64,
    instance: Entity,
    owner: Entity,
    agent: &'w NavAgentComponent,
    /// Which of the level's bodies it has; `None` when there is no navmesh for
    /// it.
    body: Option<usize>,
    speed: f64,
    /// How near counts as there.
    close: f64,
    going: AtomicRefMut<'w, Going>,
    /// Where its object is, in the world, and whether it has a parent.
    pose: TransformValue,
    has_parent: bool,
    ground: &'w Ground,
    /// Where it is in the space of its ground.
    position: DVec3,
    radius: f64,
    height: f64,
    /// It began or ceased to swim.
    changed: Option<bool>,
    /// It is higher or lower in the water than it was.
    bobs: bool,
    /// How the water that it swims in flows, along the ground's x and z.
    flow: DVec2,
}

/// What to do to an object.
enum Act {
    Walk {
        velocity: DVec2,
        speed: f64,
    },
    /// Both in the space of its ground.
    Place {
        at: DVec3,
        facing: DVec3,
    },
    Nothing,
}

/// What an agent is about to do.
enum Step {
    Do(Act),
    /// Walk on from here, at best with this velocity.
    Walk(Place, DVec2),
}

/// Move every agent that is going somewhere. Call it once a frame, before
/// characters move.
pub fn drive(world: &mut World, seconds: f32) {
    profiling::profile_scope!("NPCs::Agents");
    if seconds <= 0.0 || !has_authority(world) {
        return;
    }
    let navigation = navigation::of(world);
    if navigation.is_some() {
        post::follow(world);
    }
    // Those whose bodies others move are not walked.
    let (drivers, afloat) = driven::mark(world);
    let Some(navigation) = navigation else {
        give_up(world, "the level has no navmesh");
        driven::drive(world, drivers, None, seconds);
        return;
    };
    let done = go_on(world, &navigation.read(), seconds);
    let characters = Character::resolve();
    let bodies = CharacterController::resolve();
    for done in done {
        for walk in done.characters {
            if let Some(bodies) = bodies {
                keep_in_crowd(world, bodies, &walk);
            }
            if let Some(characters) = characters {
                ask_to_walk(world, characters, &walk);
            }
        }
        for (on, name, fields) in done.events {
            queue_component_event(world, on, name, fields);
        }
        for (owner, montage) in done.montages {
            play_montage(world, owner, montage);
        }
    }
    driven::drive(world, drivers, Some(&navigation), seconds);
    afloat::drive(world, &afloat, &navigation.read(), seconds);
    say_courses(world);
}

/// A frame of everyone on every core.
fn go_on(world: &World, navigation: &Navigation, seconds: f32) -> Vec<Done> {
    let started = Instant::now();
    let together = &mut *navigation.together.lock();
    let (turns, shared) = (&mut together.turns, &mut together.shared);
    turns.follow(world);
    let mut walkers = gather(world, navigation, turns, f64::from(seconds));
    float(world, &mut walkers);
    let slots = &turns.slots;
    let doing = slots.iter().map(|slot| slot.doing).collect();
    let others = &mut together.others;
    let (crowd, ()) = rayon::join(
        || crowd(world, navigation, others, slots, seconds),
        || search(world, navigation, shared, &mut walkers, seconds),
    );
    let everyone = Everyone { crowd, doing };
    profiling::profile_scope!("NPCs::Steps");
    let mut done: Vec<Done> = walkers
        .par_iter_mut()
        .map(|walkers| step(world, navigation, &everyone, turns, walkers))
        .collect();
    drop(walkers);
    for (who, seen, doing, pause) in done.iter_mut().flat_map(|done| done.turns.drain(..)) {
        turns.set(who, seen, doing, pause);
    }
    turns.took(started.elapsed(), Part::Walking.time());
    done
}

/// Tell those who want to know of an object that an agent moves where it goes,
/// its animation first of all.
fn say_courses(world: &mut World) {
    let of = |object: Entity| {
        let attached = &world.get::<ComponentAttachments>(object)?.0;
        attached.iter().find_map(|&instance| {
            let agent = world.get::<NavAgentComponent>(instance)?;
            let going = world.get::<OnItsWay>(instance)?.0.borrow();
            if !attachments::is_enabled(world, instance) {
                return None;
            }
            let speed = agent.pace(&going);
            if let Some(afloat) = &going.afloat {
                going.goal?;
                return Some((afloat.ahead(), speed, agent.acceleration));
            }
            let route = going.route.as_ref()?;
            // As far as it gets in that time, and the point after.
            let mut left = f64::from(speed) * TOLD;
            let mut at = going.before?;
            let near = |to: &DVec3| {
                let is_near = left > 0.0;
                left -= std::mem::replace(&mut at, *to).distance(*to);
                is_near
            };
            let over = |to: DVec3| match &going.round {
                None => to + DVec3::Y * going.raised(),
                Some(round) => to + round.ground.up(to) * going.raised(),
            };
            let way = route.ahead().map(over).take_while(near);
            let way: Vec<_> = way.map(|to| going.to_world(to)).collect();
            Some((way, speed, agent.acceleration))
        })
    };
    let told: Vec<_> = world
        .query::<&Course>()
        .filter_map(|(object, _)| Some((object, of(object)?)))
        .collect();
    for (object, (way, speed, acceleration)) in told {
        if let Some(mut course) = world.get_mut::<Course>(object) {
            course.say(way, speed, acceleration, None);
        }
    }
}

fn give_up(world: &mut World, why: &str) {
    let mut waiting = Vec::new();
    for (instance, going) in world.query::<&OnItsWay>() {
        let mut going = going.0.borrow_mut();
        if going.goal.is_some() && !going.driven {
            going.end(Status::Failed(why.into()));
            going.reported = true;
            waiting.push(instance);
        }
    }
    for instance in waiting {
        queue_component_event(
            world,
            instance,
            COULD_NOT_REACH,
            vec![DynValue::Str(why.into())],
        );
    }
}

/// Ask the animation of `owner` to play `montage`, where it has one.
fn play_montage(world: &mut World, owner: Entity, montage: String) {
    if let Err(why) = tasks::play_montage(world, owner, montage) {
        tracing::debug!("a link's montage was not played: {why}");
    }
}

/// Those whose turn it is, by [`TOGETHER`]: nobody is moved in memory after.
fn gather<'w>(
    world: &'w World,
    navigation: &'w Navigation,
    turns: &mut Turns,
    seconds: f64,
) -> Vec<Vec<Walker<'w>>> {
    profiling::profile_scope!("NPCs::Gather");
    let gone = AtomicBool::new(false);
    let gather = |(who, slot): (usize, &mut Slot)| {
        let instance = slot.instance;
        let (waited, still) = match slot.pass(seconds) {
            Pass::Wait => {
                stand_on(world, navigation, slot);
                return None;
            }
            Pass::GoOn(still) => {
                go_on_as_before(world, navigation, slot, still);
                return None;
            }
            Pass::Turn { waited, still } => (waited, still),
        };
        let agent = world.get::<NavAgentComponent>(instance);
        let link = world.get::<ComponentOwner>(instance);
        let Some(((agent, link), going)) = agent.zip(link).zip(world.get::<OnItsWay>(instance))
        else {
            gone.store(true, Ordering::Relaxed);
            slot.seen = Seen::NOWHERE;
            return None;
        };
        if !link.is_enabled() {
            (slot.seen, slot.doing) = (Seen::NOWHERE, Doing::default());
            return None;
        }
        // Someone else moves it ([`driven`]).
        if going.0.borrow().driven {
            (slot.seen, slot.doing) = (Seen::NOWHERE, Doing::default());
            return None;
        }
        let mut walker = Walker::new(world, navigation, instance, agent, link.entity(), going);
        (walker.who, walker.seconds, walker.still) = (who, waited, still);
        walker.look(navigation);
        (slot.seen, slot.doing) = walker.seen();
        Some(walker)
    };
    let all = turns.slots.par_chunks_mut(TOGETHER).enumerate();
    let walkers = all.map(|(chunk, slots)| {
        let slots = (chunk * TOGETHER..).zip(slots);
        slots.filter_map(&gather).collect()
    });
    let walkers = walkers.collect();
    turns.stale = gone.into_inner();
    walkers
}

/// Between its turns, an agent goes on over the ground as it last did.
fn go_on_as_before(world: &World, navigation: &Navigation, slot: &mut Slot, seconds: f64) {
    let on = slot.instance;
    let agent = world.get::<NavAgentComponent>(on);
    let link = world.get::<ComponentOwner>(on);
    let Some(((agent, link), going)) = agent.zip(link).zip(world.get::<OnItsWay>(on)) else {
        return;
    };
    let going = &mut *going.0.borrow_mut();
    let body = going.body.and_then(|body| navigation.bodies.get(body));
    let (Some(body), Some(here), None) = (body, going.place, &going.crossing) else {
        return;
    };
    let (mesh, ground) = (&body.mesh, &body.ground);
    let object = link.entity();
    let Some((pose, has_parent)) = stands(world, object) else {
        return;
    };
    // Something else moved it, or its ground is not there any more: its next
    // turn sees to that.
    let then = going.then(&pose, ground);
    let is_there =
        (ground.over(here, going.raised())).abs_diff_eq(on_its_ground(then, &pose), 1e-4);
    if !link.is_enabled() || !is_there || !mesh.is_valid(here.polygon) {
        return;
    }
    let way = slot.seen.one.mover.velocity;
    let moved = mesh.walk(here, ground.grid.stepped(here.point, way * seconds));
    let moved = moved.place;
    going.place = Some(moved);
    let at = ground.over(moved, going.raised());
    let most = agent.turn_rate.max(0.0) * seconds as f32;
    if let Some(on) = &mut slot.seen.on {
        let way = ground.grid.turned(here.point, moved.point, way);
        slot.seen.one.mover.velocity = way;
        (on.at, on.velocity) = (at, ground.across(at, way));
        going.turn(ground, here, moved);
    }
    let facing = ground.across(at, slot.seen.one.mover.velocity);
    let pose = ground.put(then.at, pose, at, facing, most);
    going.is_put(ground, &pose);
    write(world, object, pose, has_parent);
}

/// An agent whose planet moves goes along with it, whatever else it does.
fn stand_on(world: &World, navigation: &Navigation, slot: &Slot) {
    let planet = slot.seen.on.as_ref().map(|on| on.planet as usize);
    let planet = planet.and_then(|planet| navigation.planets.all().get(planet));
    if !planet.is_some_and(|planet| planet.moved) {
        return;
    }
    let link = world.get::<ComponentOwner>(slot.instance);
    let going = world.get::<OnItsWay>(slot.instance);
    let Some((link, going)) = link.zip(going) else {
        return;
    };
    let going = &mut *going.0.borrow_mut();
    let body = going.body.and_then(|body| navigation.bodies.get(body));
    let (Some(body), Some((pose, false)), true) =
        (body, stands(world, link.entity()), link.is_enabled())
    else {
        return;
    };
    let ground = &body.ground;
    let then = going.then(&pose, ground);
    let at = on_its_ground(then, &pose);
    let pose = ground.put(then.at, pose, at, DVec3::ZERO, 0.0);
    going.is_put(ground, &pose);
    write(world, link.entity(), pose, false);
}

/// Where the ground was when its object was put where it is.
#[derive(Clone, Copy)]
struct Then {
    is_planet: bool,
    at: Placement,
}

/// Where an object is in the space of its ground, that was there `then`.
fn on_its_ground(then: Then, pose: &TransformValue) -> DVec3 {
    let world = DVec3::from_array(pose.position);
    if then.is_planet {
        then.at.to_local(world)
    } else {
        world
    }
}

impl Going {
    fn then(&self, pose: &TransformValue, ground: &Ground) -> Then {
        let world = DVec3::from_array(pose.position);
        let stood = self.round.as_ref().filter(|round| round.world == world);
        Then {
            is_planet: ground.planet.is_some(),
            at: stood.map_or(ground.at, |round| round.then),
        }
    }

    /// Its object is at `pose` now.
    fn is_put(&mut self, ground: &Ground, pose: &TransformValue) {
        if ground.planet.is_none() {
            self.round = None;
            return;
        }
        let round = Round {
            ground: *ground,
            world: DVec3::from_array(pose.position),
            then: ground.at,
        };
        match &mut self.round {
            Some(known) => **known = round,
            known => *known = Some(Box::new(round)),
        }
    }

    fn to_world(&self, space: DVec3) -> DVec3 {
        let round = self.round.as_ref();
        round.map_or(space, |round| round.ground.to_world(space))
    }
}

/// Where an object stands in the world, and whether it has a parent.
fn stands(world: &World, object: Entity) -> Option<(TransformValue, bool)> {
    let has_parent = world.get::<Parent>(object).is_some();
    let pose = if has_parent {
        world_transform_of(world, object)
    } else {
        world.get::<Transform>(object).map(|at| at.load())
    };
    Some((pose?, has_parent))
}

impl<'w> Walker<'w> {
    fn new(
        world: &World,
        navigation: &'w Navigation,
        instance: Entity,
        agent: &'w NavAgentComponent,
        owner: Entity,
        going: &'w OnItsWay,
    ) -> Self {
        let mut going = going.0.borrow_mut();
        if going.before.is_none() || going.kept == 0.0 {
            going.is_character = has_class(world, owner, CHARACTER);
        }
        let speed = agent.pace(&going);
        let close = going.trip.stop_within.unwrap_or(agent.stop_within);
        let nowhere = TransformValue {
            position: [f64::NAN; 3],
            ..TransformValue::default()
        };
        let (pose, has_parent) = stands(world, owner).unwrap_or((nowhere, false));
        let body = navigation.index_at(&agent.body, DVec3::from_array(pose.position));
        going.change_ground(body);
        let ground = body.map_or(&*LEVEL, |body| &navigation.bodies[body].ground);
        let then = going.then(&pose, ground);
        if going.round.is_some() || then.is_planet {
            let stood = Round {
                ground: *ground,
                world: DVec3::from_array(pose.position),
                then: then.at,
            };
            going.round = then.is_planet.then(|| Box::new(stood));
        }
        if let (None, Some(Goal::Point(point))) = (going.point, going.goal) {
            going.point = Some(ground.to_space(point));
        }
        let size = body.map(|body| navigation.bodies[body].body);
        let (radius, height) = size.map_or((0.3, 1.8), |b| (b.radius.into(), b.height.into()));
        Self {
            who: 0,
            seconds: 0.0,
            still: 0.0,
            instance,
            owner,
            agent,
            body,
            speed: speed.into(),
            close: close.max(0.05).into(),
            going,
            pose,
            has_parent,
            ground,
            position: on_its_ground(then, &pose),
            radius,
            height,
            changed: None,
            bobs: false,
            flow: DVec2::ZERO,
        }
    }

    /// As the others see it.
    fn seen(&self) -> (Seen, Doing) {
        let going = &*self.going;
        let one = One {
            mover: Mover {
                position: flat(self.position),
                velocity: going.velocity,
                radius: self.radius,
                gives_way: self.agent.avoids_others && going.crossing.is_none(),
            },
            floor: self.ground.height(self.position) - going.raised(),
            height: self.height,
        };
        let one = Seen::new(one, self.ground, self.position);
        let doing = Doing {
            is_going: going.goal.is_some(),
            stands_for: going.stands.then_some(going.aim),
        };
        (one, doing)
    }

    /// See where it is, and how it came there.
    fn look(&mut self, navigation: &Navigation) {
        let going = &mut *self.going;
        let ground = self.ground;
        going.went = going.before.map_or(DVec2::ZERO, |before| {
            ground.along(self.position, self.position - before) / self.seconds
        });
        going.velocity = going.went - std::mem::take(&mut going.shoved);
        if going.before.replace(self.position).is_none() {
            // Not all of a crowd in the same frame.
            let turn = self.instance.bits().wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
            going.kept = REACT * turn as f64 / f64::from(u32::MAX);
        }
        if let Some(mesh) = self.body.and_then(|body| navigation.mesh(body))
            && going.crossing.is_none()
        {
            let left = going.place.filter(|place| {
                // Through a planet's frame and back it is not the last digit.
                let slack = if ground.planet.is_some() { 1e-5 } else { 0.0 };
                let put = ground.over(*place, going.raised());
                put.abs_diff_eq(self.position, slack) && mesh.is_valid(place.polygon)
            });
            // Where it was put, unless something else moved it.
            if left.is_none() {
                let at = ground
                    .grid
                    .to_map(ground.lowered(self.position, going.rides));
                let known = going.place.filter(|place| mesh.is_valid(place.polygon));
                // It does not step over to the first ground that is there.
                let is_early = known.is_none()
                    && mesh.tile(TileKey::at(mesh.grid(), at)).is_none()
                    && self.body.is_some_and(|body| {
                        navigation.is_coming(body, self.position, self.position)
                    });
                going.place = None;
                if !is_early {
                    going.place = place(mesh, known, at, self.height);
                    if going.place.is_none() && going.swims {
                        // The water went from under it.
                        going.place = mesh.nearest(at, REACH, DRAINED);
                    }
                }
                if let Some(place) = going.place {
                    let raised = at.y - place.point.y + going.rides;
                    if going.swims || going.bob != 0.0 || is_swum(mesh, place) {
                        going.bob = raised - going.lift;
                    } else {
                        going.lift = raised;
                    }
                }
            }
            if let Some(place) = going.place {
                let swims = is_swum(mesh, place);
                if std::mem::replace(&mut going.swims, swims) != swims {
                    self.changed = Some(swims);
                    self.speed = self.agent.pace(going).into();
                }
            }
        }
    }
}

/// Whether those at a place on `mesh` swim there.
fn is_swum(mesh: &Navmesh, at: Place) -> bool {
    mesh.ground(at.polygon) == Some(SWUM)
}

/// Have those who swim as deep in the water as they float, wherever its
/// surface is by now and with its waves but no deeper than the bed, and those who come
/// out of it on the ground, and see how it flows. Physics does both for characters: of
/// them it sees how far the waves lift them.
fn float(world: &World, walkers: &mut [Vec<Walker>]) {
    let is_afloat = |walker: &&mut Walker| {
        let going = &*walker.going;
        let is_wet = going.swims || going.bob != 0.0 || going.rides != 0.0;
        // A wave may have taken one that waded.
        let is_lost = going.is_character && going.place.is_none();
        (is_wet || is_lost)
            && going.crossing.is_none()
            && (going.is_character || going.place.is_some())
    };
    let all = walkers.iter_mut().flatten();
    let all: Vec<&mut Walker> = all.filter(is_afloat).collect();
    if all.is_empty() {
        return;
    }
    profiling::profile_scope!("NPCs::Float");
    let feet = |walker: &&mut Walker| {
        let going = &*walker.going;
        let place = going.place.filter(|_| !going.is_character);
        let at = place.map(|place| walker.ground.over(place, 0.0));
        walker.ground.to_world(at.unwrap_or(walker.position))
    };
    let points: Vec<DVec3> = all.iter().map(feet).collect();
    let mut wet = vec![None; points.len()];
    let lifts = Liquids::with_waves(world).read_apart(&points, &mut wet);
    let mut beds = None;
    for ((walker, wet), lift) in all.into_iter().zip(wet).zip(lifts) {
        if walker.going.is_character {
            let is_in = wet.is_some_and(|wet| wet.depth + lift.height > 0.0);
            walker.going.rides = if is_in { lift.height } else { 0.0 };
            continue;
        }
        let swims = walker.going.swims;
        if let Some(wet) = wet.filter(|wet| swims && wet.depth > 0.0 && wet.flow.is_finite()) {
            let ground = walker.ground;
            let flow = match ground.planet {
                Some(_) => ground.at.rotation.inverse() * wet.flow,
                None => wet.flow,
            };
            walker.flow = ground.along(walker.position, flow);
        }
        let going = &mut *walker.going;
        let over = wet.filter(|_| going.swims).map_or(0.0, |wet| {
            (wet.depth - walker.height * FLOATS).clamp(-WAVES, WAVES)
        });
        going.rides = if going.swims { lift.height } else { 0.0 };
        let over = over + going.rides;
        // The surface is ahead of the navmesh, and the bed may be nearer.
        let over = match going.place.filter(|_| over < 0.0) {
            Some(place) => {
                let [feet, down] = [0.0, -1.0]
                    .map(|height| walker.ground.to_world(walker.ground.over(place, height)));
                let beds = beds.get_or_insert_with(|| Beds::of(world));
                let ways = [feet, down - feet];
                let owner = walker.owner;
                let over = -beds.under(&mut going.bed, owner, ways, -over, walker.seconds);
                // A trough takes nobody farther down than they get.
                going.rides = going.rides.max(over);
                over
            }
            None => over,
        };
        let most = SINKS * walker.seconds;
        let off = over - going.bob;
        walker.bobs = off.abs() > if going.swims { 1e-3 } else { 0.0 };
        if walker.bobs {
            going.bob += off.clamp(-most, most);
        }
    }
}

/// How fast one that goes at `speed` gets along `way`, of length 1.
fn pace(way: DVec2, speed: f64, flow: DVec2) -> f64 {
    if flow == DVec2::ZERO {
        return speed;
    }
    current::pace(upright(way), speed, upright(flow)).max(SLOWEST)
}

/// Where an object is.
fn position(world: &World, object: Entity) -> Option<DVec3> {
    if world.get::<Parent>(object).is_none() {
        return Some(DVec3::from_array(
            world.get::<Transform>(object)?.load().position,
        ));
    }
    world_matrix_of(world, object).map(|matrix| matrix.w_axis.truncate())
}

/// Where on the navmesh `position` is, a place of its map, knowing where it
/// was.
fn place(mesh: &Navmesh, before: Option<Place>, position: DVec3, height: f64) -> Option<Place> {
    if let Some(before) = before.filter(|before| mesh.is_valid(before.polygon)) {
        let grid = mesh.grid();
        let to = grid.beside(before.point, grid.to_space(position));
        let moved = mesh.walk(before, to.unwrap_or(position)).place;
        let aside = grid.way(position, moved.point).length();
        let above = moved.point.y - position.y;
        if aside < 0.05 && above.abs() < height {
            return Some(moved);
        }
    }
    mesh.nearest(position, REACH, height + 0.5)
}

fn has_class(world: &World, owner: Entity, class: &str) -> bool {
    let attached = world.get::<ComponentAttachments>(owner);
    attached.is_some_and(|attached| {
        let mut metas = attached
            .0
            .iter()
            .filter_map(|&at| attachments::meta(world, at));
        metas.any(|meta| meta.class_name == class)
    })
}

#[derive(Clone, Copy, Default)]
struct Doing {
    is_going: bool,
    /// Where it was sent, if it stands at the end of its way.
    stands_for: Option<DVec3>,
}

/// Everyone there is to keep clear of. The agents come first, by their number.
struct Everyone {
    crowd: Crowd,
    /// Of the agents.
    doing: Vec<Doing>,
}

impl Everyone {
    /// Those within `radii` times the two bodies of number `mine`.
    fn touching(&self, mine: usize, radii: f64) -> impl Iterator<Item = usize> {
        let all = self.crowd.all();
        let near = self.crowd.near(mine, 0.0);
        let radius = |who: usize| all[who].mover.radius;
        near.iter()
            .filter(|&(who, away)| away < (radius(mine) + radius(who)) * radii)
            .map(|(who, _)| who)
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Whether nobody but number `mine`, of `radius`, is on `at`.
    fn is_free(&self, mine: usize, at: DVec3, radius: f64) -> bool {
        let all = self.crowd.all().iter().enumerate();
        let mut others = all.filter(|&(who, _)| who != mine);
        !others.any(|(_, one)| one.mover.position.distance(flat(at)) < radius + one.mover.radius)
    }

    /// Whether someone else on their way is close to number `mine`.
    fn is_in_a_crowd(&self, mine: usize) -> bool {
        let going = |who: usize| self.doing.get(who).is_some_and(|doing| doing.is_going);
        self.touching(mine, 3.0).any(going)
    }

    /// Whether number `mine` is up against someone who already stands where
    /// it was sent: a crowd sent to one point has no room on it.
    fn joins_others(&self, mine: usize, aim: DVec3) -> bool {
        self.touching(mine, 1.5).any(|who| {
            let stands = self.doing.get(who).and_then(|doing| doing.stands_for);
            stands.is_some_and(|at| at.distance(aim) <= FOLLOW)
        })
    }
}

/// The agents with the characters that nothing here moves.
fn crowd(
    world: &World,
    navigation: &Navigation,
    others: &mut Others,
    agents: &[Slot],
    seconds: f32,
) -> Crowd {
    profiling::profile_scope!("NPCs::Crowd");
    let has_planets = !navigation.planets.all().is_empty();
    let on_ball = |seen: &Seen| {
        let on = seen.on.as_ref()?;
        Some(OnBall {
            ball: on.planet,
            at: on.at,
        })
    };
    let mut all: Vec<One> = agents.iter().map(|slot| slot.seen.one).collect();
    let mut on: Vec<Option<OnBall>> = Vec::new();
    if has_planets {
        on.extend(agents.iter().map(|slot| on_ball(&slot.seen)));
    }
    others.since += seconds;
    if others.since >= LOOK_AROUND {
        others.since = 0.0;
        let found: HashSet<Entity> = world
            .query::<(&ComponentMeta, &ComponentOwner)>()
            .filter(|(_, (meta, link))| meta.class_name == CHARACTER && link.is_enabled())
            .map(|(_, (_, link))| link.entity())
            .filter(|&owner| !is_walker(world, owner))
            .collect();
        others.seen.retain(|owner, _| found.contains(owner));
        for owner in found {
            others.seen.entry(owner).or_default();
        }
    }
    // Some may have been sent somewhere since.
    others.seen.retain(|&owner, _| !is_walker(world, owner));
    for (&owner, before) in &mut others.seen {
        let Some(position) = position(world, owner) else {
            continue;
        };
        let ground = navigation.planets.ground_at(position);
        let position = ground.to_space(position);
        let known = before.filter(|(planet, _)| *planet == ground.planet);
        let velocity = known.map_or(DVec2::ZERO, |(_, before)| {
            ground.along(position, position - before) / f64::from(seconds)
        });
        *before = Some((ground.planet, position));
        let one = One {
            mover: Mover {
                position: flat(position),
                velocity,
                radius: 0.4,
                gives_way: false,
            },
            floor: ground.height(position),
            height: 1.8,
        };
        all.push(one);
        if has_planets {
            on.push(on_ball(&Seen::new(one, &ground, position)));
        }
    }
    if !has_planets {
        return Crowd::new(all);
    }
    let grids = navigation.planets.all().iter().map(|planet| planet.grid());
    Crowd::around(&grids.collect::<Vec<_>>(), all, &on)
}

/// Whether an object is moved here.
fn is_walker(world: &World, object: Entity) -> bool {
    let attached = world.get::<ComponentAttachments>(object);
    attached.is_some_and(|attached| {
        let mut attached = attached.0.iter();
        attached
            .any(|&at| world.get::<OnItsWay>(at).is_some() && attachments::is_enabled(world, at))
    })
}

type Event = (Entity, &'static str, Vec<DynValue>);

/// What a character is asked for: which way in the world, and how fast it can.
struct Walk {
    owner: Entity,
    velocity: DVec3,
    speed: f64,
    swims_at: f32,
    in_crowd: bool,
}

/// What a step leaves to do with the world to itself.
#[derive(Default)]
struct Done {
    /// Characters walk by themselves.
    characters: Vec<Walk>,
    events: Vec<Event>,
    /// Montages to play on those that began to cross.
    montages: Vec<(Entity, String)>,
    /// How each stands now, by its number, and how long it pauses.
    turns: Vec<(usize, Seen, Doing, Pause)>,
}

/// Move some of the walkers.
fn step(
    world: &World,
    navigation: &Navigation,
    everyone: &Everyone,
    turns: &Turns,
    walkers: &mut [Walker],
) -> Done {
    let mut done = Done::default();
    let (mut steps, mut asks) = (Vec::with_capacity(walkers.len()), Vec::new());
    for walker in walkers.iter_mut() {
        let (who, frame) = (walker.who, walker.seconds);
        let going = &mut *walker.going;
        going.kept += frame;
        let due = going.kept + frame * 0.5 >= REACT;
        if let (Some(place), Some(_), None, false) =
            (going.place, &going.route, &going.crossing, due)
        {
            steps.push(Step::Walk(place, going.wanted));
            continue;
        }
        let step = aim(world, navigation, walker, everyone, &mut done);
        if let Step::Walk(_, wanted) = step {
            let going = &mut *walker.going;
            let before = std::mem::replace(&mut going.wanted, wanted);
            if !walker.agent.avoids_others {
                (going.chosen, going.shove) = (wanted, DVec2::ZERO);
            } else if due || (wanted == DVec2::ZERO && before != DVec2::ZERO) {
                asks.push(Ask {
                    who,
                    near: everyone.crowd.near(who, walker.speed),
                    wanted,
                    speed: walker.speed.max(wanted.length()),
                    slow: going.slow,
                    hold: frame.max(REACT),
                });
            }
        }
        if due {
            walker.going.kept = 0.0;
        }
        steps.push(step);
    }

    let mut chosen = vec![Steered::default(); asks.len()];
    let number = |who: usize| walkers.binary_search_by_key(&who, |walker| walker.who).ok();
    let wall = |ask: &Ask| {
        let walker = &walkers[number(ask.who)?];
        let mesh = navigation.mesh(walker.body?)?;
        // The navmesh ends a radius before the wall.
        let from = mesh.rim(walker.going.place?, WALL)?;
        Some(from + from.normalize_or_zero() * walker.radius)
    };
    everyone.crowd.steer(&asks, wall, &mut chosen);
    let mut told = asks.iter().zip(chosen).peekable();
    for walker in walkers.iter_mut() {
        if let Some((_, chosen)) = told.next_if(|(ask, _)| ask.who == walker.who) {
            walker.going.chosen = chosen.velocity;
            walker.going.shove = chosen.shove;
        }
    }

    let mut moves = Vec::with_capacity(walkers.len());
    for (walker, step) in walkers.iter_mut().zip(steps) {
        let act = match step {
            Step::Do(act) => act,
            Step::Walk(here, wanted) => {
                let mesh = walker.body.and_then(|body| navigation.mesh(body));
                mesh.map_or(Act::Nothing, |mesh| {
                    step_on(mesh, walker, everyone, here, wanted)
                })
            }
        };
        report(walker, &mut done.events);
        let ground = walker.ground;
        // Those whose planet moved go along, whatever they do.
        let then = |going: &Going| going.round.as_ref().map(|round| round.then);
        let is_left = then(&walker.going).is_some_and(|then| then != ground.at);
        let act = match act {
            Act::Nothing if is_left && !walker.going.is_character && !walker.has_parent => {
                Act::Place {
                    at: walker.position,
                    facing: DVec3::ZERO,
                }
            }
            act => act,
        };
        let mut velocity = walker.going.pace;
        match act {
            Act::Nothing => velocity = DVec2::ZERO,
            Act::Walk { velocity, speed } => {
                let way = ground.across(walker.position, velocity);
                let way = match ground.planet {
                    Some(_) => ground.at.rotation * way,
                    None => way,
                };
                done.characters.push(Walk {
                    owner: walker.owner,
                    velocity: way,
                    speed,
                    swims_at: walker.agent.swim_speed.max(0.0),
                    in_crowd: walker.agent.avoids_others,
                });
            }
            Act::Place { at, facing } => {
                walker.position = at;
                let most = walker.agent.turn_rate.max(0.0) * walker.still as f32;
                let then = then(&walker.going).unwrap_or(ground.at);
                let pose = ground.put(then, walker.pose, at, facing, most);
                walker.going.is_put(ground, &pose);
                walker.pose = pose;
                moves.push((walker.owner, under_parent(world, walker, pose)));
            }
        }
        let (mut one, doing) = walker.seen();
        one.go(ground, velocity);
        let is_going = walker.going.goal.is_some() || velocity != DVec2::ZERO || walker.bobs;
        let mut pause = Pause::default();
        if !walker.going.is_character {
            let at = DVec3::from_array(walker.pose.position);
            pause = turns.pause(at, is_going.then_some(walker.speed));
            if walker.going.crossing.is_some() {
                pause.turn = pause.step;
            }
        }
        done.turns.push((walker.who, one, doing, pause));
    }
    write_transforms(world, &moves);
    done
}

/// Where a walker wants to go now.
fn aim(
    world: &World,
    navigation: &Navigation,
    walker: &mut Walker,
    everyone: &Everyone,
    done: &mut Done,
) -> Step {
    let (who, seconds) = (walker.who, walker.seconds);
    let (speed, close) = (walker.speed, walker.close);
    let (ground, position) = (walker.ground, walker.position);
    let going = &mut *walker.going;
    let goal = going.point.filter(|_| !going.is_stage);
    let goal = goal.unwrap_or(going.aim);
    let is_coming = || match walker.body {
        Some(body) => navigation.is_coming(body, position, goal),
        None => navigation.is_arriving(),
    };
    let body = walker.body;
    let is_further = |going: &mut Going| {
        is_coming() || body.is_some_and(|body| navigation.look_further(body, &mut going.wide))
    };
    let Some(mesh) = walker.body.and_then(|body| navigation.mesh(body)) else {
        if going.goal.is_some() && !is_coming() {
            going.end(Status::Failed(format!(
                "the level has no navmesh for `{}`",
                walker.agent.body
            )));
        }
        return Step::Do(Act::Nothing);
    };
    if let Some(crossing) = &mut going.crossing {
        let way = crossing.to - crossing.from;
        let takes = if crossing.takes > 0.0 {
            crossing.takes
        } else {
            way.length().max(0.01) / speed.max(0.01)
        };
        crossing.done = (crossing.done + seconds / takes).min(1.0);
        // Over a gap in an arc; up a ladder straight.
        let up = ground.up(crossing.from);
        let rise = way.dot(up);
        let level = way - up * rise;
        let aside = level.length();
        let arc = if aside > rise.abs() {
            (aside * 0.25).min(1.0)
        } else {
            0.0
        };
        let at = crossing.from
            + way * crossing.done
            + up * (arc * 4.0 * crossing.done * (1.0 - crossing.done));
        if crossing.done >= 1.0 {
            going.crossing = None;
            going.place = None;
        }
        return Step::Do(Act::Place { at, facing: level });
    }
    let Some(here) = going.place else {
        if going.goal.is_some() && !is_coming() && going.since >= LOOK_AGAIN {
            going.end(Status::Failed(PathProblem::StartOffMesh.to_string()));
        }
        return Step::Do(Act::Nothing);
    };
    if walker.agent.returns_to_place {
        let is_free = |at: DVec3| everyone.is_free(who, at, walker.radius);
        post::keep(going, ground, position, close, seconds, is_free);
    } else {
        going.post = None;
    }
    let mut wanted = DVec2::ZERO;
    if let Some(route) = going.route.as_mut().filter(|_| going.goal.is_some()) {
        match route.onward(mesh, here, close) {
            Onward::Walk { to, left } => {
                // In time to stand still there, when it is the last point.
                let brakes = (1.4 * f64::from(walker.agent.acceleration.max(0.1)) * left).sqrt();
                let way = ground.grid.way(here.point, to).normalize_or_zero();
                let fastest = pace(way, speed, walker.flow);
                let slowing = (left / 0.3).min(brakes);
                let slowing = slowing.clamp(SLOWEST, fastest.max(SLOWEST)).min(fastest);
                wanted = way * slowing;
                // Around a goal others already stand on.
                let near = left < walker.radius * 3.0 + close;
                if going.slow >= 1.5 && (near || everyone.joins_others(who, going.aim)) {
                    end_of_way(going, is_further);
                }
            }
            Onward::Cross { id, from, to } => {
                let way = ground.along(from, from - ground.over(here, 0.0));
                if way.length() > close {
                    wanted = way.normalize_or_zero() * speed;
                } else if world
                    .get::<NavLinkComponent>(Entity::from_bits(id))
                    .is_some_and(|link| link.shut)
                {
                    // Stand before it, and say so once.
                    if going.waits_at.replace(id) != Some(id) {
                        done.events.push((
                            Entity::from_bits(id),
                            LINK_WAITING,
                            vec![DynValue::U64(walker.owner.bits())],
                        ));
                    }
                } else {
                    let link = world.get::<NavLinkComponent>(Entity::from_bits(id));
                    let takes = link.map_or(0.0, |link| f64::from(link.seconds.max(0.0)));
                    let montage = link.map(|link| link.montage_asset.trim());
                    if let Some(montage) = montage.filter(|montage| !montage.is_empty()) {
                        done.montages.push((walker.owner, montage.to_owned()));
                    }
                    going.waits_at = None;
                    if std::mem::take(&mut going.swims) {
                        walker.changed = Some(false);
                    }
                    route.crossed();
                    going.crossing = Some(Crossing {
                        from: position,
                        to: to + ground.up(to) * going.lift,
                        done: 0.0,
                        takes,
                    });
                    done.events.push((
                        Entity::from_bits(id),
                        LINK_USED,
                        vec![DynValue::U64(walker.owner.bits())],
                    ));
                    let up = ground.up(from);
                    return Step::Do(Act::Place {
                        at: position,
                        facing: (to - from).reject_from_normalized(up),
                    });
                }
            }
            Onward::There => end_of_way(going, is_further),
        }
        if going.goal.is_none() {
            wanted = DVec2::ZERO;
        }
    }
    Step::Walk(here, wanted)
}

/// Walk on from `here` with the velocity it chose, when it wants `wanted`.
fn step_on(
    mesh: &Navmesh,
    walker: &mut Walker,
    everyone: &Everyone,
    here: Place,
    wanted: DVec2,
) -> Act {
    let (who, seconds, ground) = (walker.who, walker.seconds, walker.ground);
    let going = &mut *walker.going;
    let mut velocity = going.chosen;
    going.slow = patience(going.slow, going.went, wanted, seconds);
    going.stuck = if going.slow < 2.0 {
        0.0
    } else if everyone.is_in_a_crowd(who) {
        going.stuck + seconds as f32 * (GIVE_UP / GIVE_UP_IN_A_CROWD)
    } else {
        going.stuck + seconds as f32
    };
    if going.goal.is_some() && going.stuck > GIVE_UP {
        let why = if walker.flow != DVec2::ZERO && walker.flow.length() >= walker.speed {
            "the current is too strong"
        } else {
            "something is in the way"
        };
        going.end(Status::Failed(why.into()));
        velocity = DVec2::ZERO;
    }
    if walker.flow != DVec2::ZERO {
        let speed = walker.speed.max(SLOWEST);
        velocity = flat(current::carried(
            upright(velocity),
            speed,
            upright(walker.flow),
        ));
    }
    if !going.is_character {
        let most = f64::from(walker.agent.acceleration.max(0.1)) * seconds;
        velocity = going.pace + (velocity - going.pace).clamp_length_max(most);
    }
    // Never over the rim, whoever pushes.
    let mut pushed = here;
    if going.shove != DVec2::ZERO {
        let to = ground.grid.stepped(here.point, going.shove * walker.still);
        pushed = mesh.walk(here, to).place;
        going.shoved = ground.grid.way(here.point, pushed.point) / walker.still;
    }
    let to = ground.grid.stepped(pushed.point, velocity * walker.still);
    let moved = mesh.walk(pushed, to).place;
    // As fast as that took it: along a wall there is less of it left.
    going.pace = ground.grid.way(pushed.point, moved.point) / walker.still;
    if going.is_character {
        return Act::Walk {
            velocity: going.pace + going.shoved,
            speed: walker.speed,
        };
    }
    if velocity == DVec2::ZERO && going.shove == DVec2::ZERO && !walker.bobs {
        return Act::Nothing;
    }
    going.place = Some(moved);
    going.turn(ground, here, moved);
    let at = ground.over(moved, going.raised());
    let facing = if wanted == DVec2::ZERO {
        DVec3::ZERO
    } else {
        // It swims against a current that it is held by.
        ground.across(ground.over(here, 0.0), velocity - walker.flow)
    };
    Act::Place { at, facing }
}

/// The way is walked: arrived, unless it only led near.
fn end_of_way(going: &mut Going, is_further: impl Fn(&mut Going) -> bool) {
    // Following, a new way is on its way when the target has moved on. One sent
    // elsewhere may still wait for its turn to search.
    if going.search.is_some() || going.is_old_way {
        return;
    }
    let near = going.route.as_ref().is_some_and(|route| route.path.partial);
    if near && is_further(going) || !near && going.is_stage {
        // The rest of the way may be there in a moment, and there is a next
        // part of it.
        (going.route, going.since) = (None, LOOK_AGAIN);
        return;
    }
    going.stands = true;
    going.end(if near {
        Status::Failed("there is no way there".into())
    } else {
        Status::Arrived
    });
}

/// Say how it ended, the frame it does: a moving agent has a goal. And whether
/// it began or ceased to swim.
fn report(walker: &mut Walker, events: &mut Vec<Event>) {
    match walker.changed.take() {
        Some(true) => events.push((walker.instance, STARTED_SWIMMING, Vec::new())),
        Some(false) => events.push((walker.instance, STOPPED_SWIMMING, Vec::new())),
        None => {}
    }
    if walker.going.goal.is_none() && !std::mem::replace(&mut walker.going.reported, true) {
        match &walker.going.status {
            Status::Arrived => events.push((walker.instance, ARRIVED, Vec::new())),
            Status::Failed(why) => events.push((
                walker.instance,
                COULD_NOT_REACH,
                vec![DynValue::Str(why.clone())],
            )),
            Status::Idle | Status::Moving => {}
        }
    }
}

/// The transform, under its parent, of the object of `walker` at `pose`.
fn under_parent(world: &World, walker: &Walker, pose: TransformValue) -> TransformValue {
    if walker.has_parent {
        local_for_entity(world, walker.owner, pose)
    } else {
        pose
    }
}

fn write(world: &World, object: Entity, pose: TransformValue, has_parent: bool) {
    let pose = if has_parent {
        local_for_entity(world, object, pose)
    } else {
        pose
    };
    write_transforms(world, &[(object, pose)]);
}

/// Those who look out for each other do not stop each other: with bodies that
/// do, two groups that meet in a doorway hold each other there for good.
fn keep_in_crowd(world: &mut World, bodies: CharacterController, walk: &Walk) {
    if let Some(body) = bodies.on(world, walk.owner)
        && bodies.in_crowd.get(world, body) != Some(&walk.in_crowd)
    {
        bodies.in_crowd.set(world, body, walk.in_crowd);
    }
}

/// Ask a character to walk.
fn ask_to_walk(world: &mut World, characters: Character, walk: &Walk) {
    let (velocity, speed) = (walk.velocity, walk.speed);
    if velocity.length() < 0.01 || speed <= 0.0 {
        return;
    }
    let Some(character) = characters.on(world, walk.owner) else {
        return;
    };
    let share = (velocity / speed).as_vec3();
    // The character walks at its own speed: this one's, while it is sent
    // somewhere.
    characters.walk_speed.set(world, character, speed as f32);
    characters.swim_speed.set(world, character, walk.swims_at);
    characters
        .world_input
        .set(world, character, share.to_array());
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}

fn upright(way: DVec2) -> DVec3 {
    DVec3::new(way.x, 0.0, way.y)
}
