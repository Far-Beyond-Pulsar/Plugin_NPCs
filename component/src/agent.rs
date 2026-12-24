//! Walking an object along the navmesh.
//!
//! [`move_to`] says where to; [`drive`], once a frame, finds the way, keeps
//! agents out of each other's way and moves them: a character by asking it to
//! walk, anything else by moving its object over the ground.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use atomic_refcell::{AtomicRefCell, AtomicRefMut};
use engine_class_derive::{engine_class, world_component};
use glam::{DVec2, DVec3, Vec3};
use npcs_nav::avoid::{Mover, patience};
use npcs_nav::crowd::{Ask, Crowd, One};
use npcs_nav::walk::{Onward, Route, WALL};
use npcs_nav::{Navmesh, PathProblem, Place, Search};
use pulsar_class::replication::{Copied, Replicated, has_authority};
use pulsar_events::gamma::{DynValue, EventDescriptor, FieldType};
use pulsar_scene_model::attachments::{self, ComponentAttachments, ComponentMeta, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::{
    local_for_entity, world_matrix_of, world_transform_of, write_transforms,
};
use pulsar_scene_model::motion::Course;
use pulsar_scene_model::{Parent, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use pulsar_world_registry::{
    ComponentEventRegistration, queue_component_event, set_component_property,
};
use rayon::iter::{IndexedParallelIterator, IntoParallelRefMutIterator, ParallelIterator};
use rayon::slice::ParallelSliceMut;
use serde_json::json;

use crate::budget::Part;
use crate::components::NAV_LINK_CLASS_NAME;
use crate::navigation::{self, Navigation, REACH};
use search::{LOOK_AGAIN, Shared, search};
use turns::{Pass, Pause, Slot, Turns, nowhere};

mod search;
mod turns;

pub const NAV_AGENT_CLASS_NAME: &str = "NavAgentComponent";
const CHARACTER: &str = "CharacterComponent";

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
/// Agents that one core takes at a time.
const TOGETHER: usize = 256;

/// Walks its object along the navmesh, to wherever Move To or Follow sends
/// it. It works without a behavior: a pet, a cart, click to move.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavAgentComponent {
    /// Who it is: a body from the project's navigation types. Empty: the
    /// first one.
    #[property]
    pub body: String,
    /// Metres per second.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub walk_speed: f32,
    /// Metres per second while `running`.
    #[property(min = 0.0, max = 100.0, step = 0.1)]
    pub run_speed: f32,
    #[property]
    pub running: bool,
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
}

impl Default for NavAgentComponent {
    fn default() -> Self {
        Self {
            body: String::new(),
            walk_speed: 1.6,
            run_speed: 4.5,
            running: false,
            acceleration: 20.0,
            stop_within: 0.3,
            avoids_others: true,
            turn_rate: 540.0,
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
}

// ── Events ──────────────────────────────────────────────────────────────────

const ARRIVED: &str = "NavAgentComponent.arrived";
const COULD_NOT_REACH: &str = "NavAgentComponent.could_not_reach";
const LINK_USED: &str = "NavLinkComponent.used";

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

/// On its way across a gap.
struct Crossing {
    from: DVec3,
    to: DVec3,
    /// From 0 to 1.
    done: f64,
}

/// What an agent is doing, on its component's entity. A frame's work on it
/// is shared between the cores, each with the agents it has borrowed.
#[derive(Default)]
struct OnItsWay(AtomicRefCell<Going>);

#[derive(Default)]
struct Going {
    goal: Option<Goal>,
    trip: Trip,
    status: Status,
    route: Option<Route>,
    search: Option<Box<Search>>,
    /// Where the way being walked, or looked for, leads.
    aim: DVec3,
    /// Seconds since the last search began, and the navmesh it was in.
    since: f32,
    revision: u64,
    place: Option<Place>,
    /// Height of the object's origin over the ground.
    lift: f64,
    before: Option<DVec3>,
    velocity: DVec2,
    /// See [`patience`], and how long that has been running out.
    slow: f64,
    stuck: f32,
    /// The velocity it wanted and the one it chose, and for how long it has
    /// kept them.
    wanted: DVec2,
    chosen: DVec2,
    kept: f64,
    /// The velocity it was last moved with, on its way to the chosen one.
    pace: DVec2,
    crossing: Option<Crossing>,
    /// Stands where its way led, or with others who do.
    stands: bool,
    /// Whoever asked has been told how it ended.
    reported: bool,
    /// Its object walks by itself. Looked up now and then.
    is_character: bool,
}

impl Going {
    fn end(&mut self, status: Status) {
        self.status = status;
        (self.goal, self.route, self.search, self.crossing) = (None, None, None, None);
        (self.slow, self.stuck) = (0.0, 0.0);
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
        if going.goal != Some(goal) {
            // The old way is walked until the new one is found.
            (going.goal, going.status, going.search) = (Some(goal), Status::Moving, None);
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

pub(crate) fn is_moving(world: &World, instance: Entity) -> bool {
    let going = world.get::<OnItsWay>(instance);
    going.is_some_and(|going| going.0.borrow().status == Status::Moving)
}

/// The points ahead of the agent of `instance`, for whoever draws them.
pub fn ahead(world: &World, instance: Entity) -> Vec<DVec3> {
    world
        .get::<OnItsWay>(instance)
        .and_then(|going| Some(going.0.borrow().route.as_ref()?.ahead().collect()))
        .unwrap_or_default()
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
    seen: HashMap<Entity, Option<DVec3>>,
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
    position: DVec3,
    radius: f64,
    height: f64,
}

/// What to do to an object.
enum Act {
    Walk { velocity: DVec2, speed: f64 },
    Place { at: DVec3, facing: DVec2 },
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
    let Some(navigation) = navigation::of(world) else {
        give_up(world, "the level has no navmesh");
        return;
    };
    let done = go_on(world, &navigation.read(), seconds);
    for done in done {
        for (owner, velocity, speed) in done.characters {
            walk(world, owner, velocity, speed);
        }
        for (on, name, fields) in done.events {
            queue_component_event(world, on, name, fields);
        }
    }
    say_courses(world);
}

/// A frame of everyone on every core.
fn go_on(world: &World, navigation: &Navigation, seconds: f32) -> Vec<Done> {
    let started = Instant::now();
    let together = &mut *navigation.together.lock();
    let (turns, shared) = (&mut together.turns, &mut together.shared);
    turns.follow(world);
    let mut walkers = gather(world, navigation, turns, f64::from(seconds));
    let (all, doing) = turns
        .slots
        .iter()
        .map(|slot| (slot.one, slot.doing))
        .unzip();
    let others = &mut together.others;
    let (crowd, ()) = rayon::join(
        || crowd(world, others, all, seconds),
        || search(world, navigation, shared, &mut walkers, seconds),
    );
    let everyone = Everyone { crowd, doing };
    profiling::profile_scope!("NPCs::Steps");
    let done: Vec<Done> = walkers
        .par_chunks_mut(TOGETHER)
        .map(|walkers| step(world, navigation, &everyone, turns, walkers))
        .collect();
    for (who, one, doing, pause) in done.iter().flat_map(|done| &done.turns) {
        turns.set(*who, *one, *doing, *pause);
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
            let route = going.route.as_ref()?;
            if !attachments::is_enabled(world, instance) {
                return None;
            }
            let speed = agent.speed(going.trip.running.unwrap_or(agent.running));
            // As far as it gets in that time, and the point after.
            let mut left = f64::from(speed) * TOLD;
            let mut at = going.before?;
            let near = |to: &DVec3| {
                let is_near = left > 0.0;
                left -= std::mem::replace(&mut at, *to).distance(*to);
                is_near
            };
            let up = DVec3::Y * going.lift;
            let way: Vec<_> = route.ahead().map(|to| to + up).take_while(near).collect();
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
        if going.goal.is_some() {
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

/// Those whose turn it is.
fn gather<'w>(
    world: &'w World,
    navigation: &Navigation,
    turns: &mut Turns,
    seconds: f64,
) -> Vec<Walker<'w>> {
    profiling::profile_scope!("NPCs::Gather");
    let gone = AtomicBool::new(false);
    let slots = turns.slots.par_iter_mut().enumerate();
    let slots = slots.with_min_len(TOGETHER);
    let walkers = slots.filter_map(|(who, slot)| {
        let instance = slot.instance;
        let (waited, still) = match slot.pass(seconds) {
            Pass::Wait => return None,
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
            slot.one = nowhere();
            return None;
        };
        if !link.is_enabled() {
            (slot.one, slot.doing) = (nowhere(), Doing::default());
            return None;
        }
        let mut walker = Walker::new(world, navigation, instance, agent, link.entity(), going);
        (walker.who, walker.seconds, walker.still) = (who, waited, still);
        walker.look(navigation);
        (slot.one, slot.doing) = walker.seen();
        Some(walker)
    });
    let walkers = walkers.collect();
    turns.stale = gone.into_inner();
    walkers
}

/// Between its turns, an agent goes on over the ground as it last did.
fn go_on_as_before(world: &World, navigation: &Navigation, slot: &Slot, seconds: f64) {
    let on = slot.instance;
    let agent = world.get::<NavAgentComponent>(on);
    let link = world.get::<ComponentOwner>(on);
    let Some(((agent, link), going)) = agent.zip(link).zip(world.get::<OnItsWay>(on)) else {
        return;
    };
    let going = &mut *going.0.borrow_mut();
    let mesh = navigation.body_index(&agent.body);
    let mesh = mesh.and_then(|body| navigation.mesh(body));
    let (Some(mesh), Some(here), None) = (mesh, going.place, &going.crossing) else {
        return;
    };
    let object = link.entity();
    let Some((pose, has_parent)) = stands(world, object) else {
        return;
    };
    // Something else moved it, or its ground is not there any more: its next
    // turn sees to that.
    let is_there =
        (here.point + DVec3::Y * going.lift).abs_diff_eq(DVec3::from_array(pose.position), 1e-4);
    if !link.is_enabled() || !is_there || !mesh.is_valid(here.polygon) {
        return;
    }
    let way = slot.one.mover.velocity;
    let to = here.point + DVec3::new(way.x, 0.0, way.y) * seconds;
    let moved = mesh.walk(here, to).place;
    going.place = Some(moved);
    let at = moved.point + DVec3::Y * going.lift;
    let most = agent.turn_rate.max(0.0) * seconds as f32;
    let pose = put(world, object, pose, has_parent, at, way, most);
    write_transforms(world, &[(object, pose)]);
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
        navigation: &Navigation,
        instance: Entity,
        agent: &'w NavAgentComponent,
        owner: Entity,
        going: &'w OnItsWay,
    ) -> Self {
        let mut going = going.0.borrow_mut();
        if going.before.is_none() || going.kept == 0.0 {
            going.is_character = has_class(world, owner, CHARACTER);
        }
        let speed = agent.speed(going.trip.running.unwrap_or(agent.running));
        let close = going.trip.stop_within.unwrap_or(agent.stop_within);
        let body = navigation.body_index(&agent.body);
        let size = body.map(|body| navigation.bodies[body].body);
        let (radius, height) = size.map_or((0.3, 1.8), |b| (b.radius.into(), b.height.into()));
        let nowhere = TransformValue {
            position: [f64::NAN; 3],
            ..TransformValue::default()
        };
        let (pose, has_parent) = stands(world, owner).unwrap_or((nowhere, false));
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
            position: DVec3::from_array(pose.position),
            radius,
            height,
        }
    }

    /// As the others see it.
    fn seen(&self) -> (One, Doing) {
        let going = &*self.going;
        let one = One {
            mover: Mover {
                position: flat(self.position),
                velocity: going.velocity,
                radius: self.radius,
                gives_way: self.agent.avoids_others && going.crossing.is_none(),
            },
            floor: self.position.y - going.lift,
            height: self.height,
        };
        let doing = Doing {
            is_going: going.goal.is_some(),
            stands_for: going.stands.then_some(going.aim),
        };
        (one, doing)
    }

    /// See where it is, and how it came there.
    fn look(&mut self, navigation: &Navigation) {
        let going = &mut *self.going;
        going.velocity = going.before.map_or(DVec2::ZERO, |before| {
            flat(self.position - before) / self.seconds
        });
        if going.before.replace(self.position).is_none() {
            // Not all of a crowd in the same frame.
            let turn = self.instance.bits().wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
            going.kept = REACT * turn as f64 / f64::from(u32::MAX);
        }
        if let Some(mesh) = self.body.and_then(|body| navigation.mesh(body))
            && going.crossing.is_none()
        {
            let left = going.place.filter(|place| {
                place.point + DVec3::Y * going.lift == self.position && mesh.is_valid(place.polygon)
            });
            // Where it was put, unless something else moved it.
            if left.is_none() {
                going.place = place(mesh, going.place, self.position, self.height);
            }
            if let (None, Some(place)) = (left, going.place) {
                going.lift = self.position.y - place.point.y;
            }
        }
    }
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

/// Where on the navmesh `position` is, knowing where it was.
fn place(mesh: &Navmesh, before: Option<Place>, position: DVec3, height: f64) -> Option<Place> {
    if let Some(before) = before.filter(|before| mesh.is_valid(before.polygon)) {
        let moved = mesh.walk(before, position).place;
        let off = moved.point - position;
        if flat(off).length() < 0.05 && off.y.abs() < height {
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
fn crowd(world: &World, others: &mut Others, mut all: Vec<One>, seconds: f32) -> Crowd {
    profiling::profile_scope!("NPCs::Crowd");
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
        let velocity = before.map_or(DVec2::ZERO, |before| {
            flat(position - before) / f64::from(seconds)
        });
        *before = Some(position);
        all.push(One {
            mover: Mover {
                position: flat(position),
                velocity,
                radius: 0.4,
                gives_way: false,
            },
            floor: position.y,
            height: 1.8,
        });
    }
    Crowd::new(all)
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

/// What a step leaves to do with the world to itself.
#[derive(Default)]
struct Done {
    /// Characters walk by themselves: which way, and how fast they can.
    characters: Vec<(Entity, DVec2, f64)>,
    events: Vec<Event>,
    /// How each stands now, by its number, and how long it pauses.
    turns: Vec<(usize, One, Doing, Pause)>,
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
        let step = aim(navigation, walker, everyone, &mut done.events);
        if let Step::Walk(_, wanted) = step {
            let going = &mut *walker.going;
            let before = std::mem::replace(&mut going.wanted, wanted);
            if !walker.agent.avoids_others {
                going.chosen = wanted;
            } else if due || (wanted == DVec2::ZERO && before != DVec2::ZERO) {
                asks.push(Ask {
                    who,
                    near: everyone.crowd.near(who, walker.speed),
                    wanted,
                    speed: walker.speed,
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

    let mut chosen = vec![DVec2::ZERO; asks.len()];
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
            walker.going.chosen = chosen;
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
        let (mut one, doing) = walker.seen();
        one.mover.velocity = walker.going.pace;
        match act {
            Act::Nothing => one.mover.velocity = DVec2::ZERO,
            Act::Walk { velocity, speed } => {
                done.characters.push((walker.owner, velocity, speed));
            }
            Act::Place { at, facing } => {
                one.mover.position = flat(at);
                one.floor = at.y - walker.going.lift;
                let most = walker.agent.turn_rate.max(0.0) * walker.still as f32;
                let (object, has_parent) = (walker.owner, walker.has_parent);
                let pose = put(world, object, walker.pose, has_parent, at, facing, most);
                moves.push((object, pose));
            }
        }
        let is_going = walker.going.goal.is_some() || one.mover.velocity != DVec2::ZERO;
        let mut pause = Pause::default();
        if !walker.going.is_character {
            pause = turns.pause(walker.position, is_going.then_some(walker.speed));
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
    navigation: &Navigation,
    walker: &mut Walker,
    everyone: &Everyone,
    events: &mut Vec<Event>,
) -> Step {
    let (who, seconds) = (walker.who, walker.seconds);
    let (speed, close) = (walker.speed, walker.close);
    let going = &mut *walker.going;
    let Some(mesh) = walker.body.and_then(|body| navigation.mesh(body)) else {
        if going.goal.is_some() && !navigation.is_arriving() {
            going.end(Status::Failed(format!(
                "the level has no navmesh for `{}`",
                walker.agent.body
            )));
        }
        return Step::Do(Act::Nothing);
    };
    if let Some(crossing) = &mut going.crossing {
        let way = crossing.to - crossing.from;
        crossing.done = (crossing.done + speed * seconds / way.length().max(0.01)).min(1.0);
        // Over a gap in an arc; up a ladder straight.
        let aside = flat(way).length();
        let arc = if aside > way.y.abs() {
            (aside * 0.25).min(1.0)
        } else {
            0.0
        };
        let mut at = crossing.from + way * crossing.done;
        at.y += arc * 4.0 * crossing.done * (1.0 - crossing.done);
        if crossing.done >= 1.0 {
            going.crossing = None;
            going.place = None;
        }
        return Step::Do(Act::Place {
            at,
            facing: flat(way),
        });
    }
    let Some(here) = going.place else {
        if going.goal.is_some() && !navigation.is_arriving() && going.since >= LOOK_AGAIN {
            going.end(Status::Failed(PathProblem::StartOffMesh.to_string()));
        }
        return Step::Do(Act::Nothing);
    };
    let mut wanted = DVec2::ZERO;
    if let Some(route) = going.route.as_mut().filter(|_| going.goal.is_some()) {
        match route.onward(mesh, here, close) {
            Onward::Walk { to, left } => {
                // In time to stand still there, when it is the last point.
                let brakes = (1.4 * f64::from(walker.agent.acceleration.max(0.1)) * left).sqrt();
                let slowing = (left / 0.3).min(brakes).clamp(0.3, speed.max(0.3));
                let slowing = slowing.min(speed);
                wanted = flat(to - here.point).normalize_or_zero() * slowing;
                // Around a goal others already stand on.
                let near = left < walker.radius * 3.0 + close;
                if going.slow >= 1.5 && (near || everyone.joins_others(who, going.aim)) {
                    end_of_way(going);
                }
            }
            Onward::Cross { id, from, to } => {
                if flat(from - here.point).length() > close {
                    wanted = flat(from - here.point).normalize_or_zero() * speed;
                } else {
                    route.crossed();
                    let up = DVec3::Y * going.lift;
                    going.crossing = Some(Crossing {
                        from: walker.position,
                        to: to + up,
                        done: 0.0,
                    });
                    events.push((
                        Entity::from_bits(id),
                        LINK_USED,
                        vec![DynValue::U64(walker.owner.bits())],
                    ));
                    return Step::Do(Act::Place {
                        at: walker.position,
                        facing: flat(to - from),
                    });
                }
            }
            Onward::There => end_of_way(going),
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
    let (who, seconds) = (walker.who, walker.seconds);
    let going = &mut *walker.going;
    let mut velocity = going.chosen;
    going.slow = patience(going.slow, going.velocity, wanted, seconds);
    going.stuck = if going.slow < 2.0 {
        0.0
    } else if everyone.is_in_a_crowd(who) {
        going.stuck + seconds as f32 * (GIVE_UP / GIVE_UP_IN_A_CROWD)
    } else {
        going.stuck + seconds as f32
    };
    if going.goal.is_some() && going.stuck > GIVE_UP {
        going.end(Status::Failed("something is in the way".into()));
        velocity = DVec2::ZERO;
    }
    if !going.is_character {
        let most = f64::from(walker.agent.acceleration.max(0.1)) * seconds;
        velocity = going.pace + (velocity - going.pace).clamp_length_max(most);
    }
    // Never over the rim, whoever pushes.
    let to = here.point + DVec3::new(velocity.x, 0.0, velocity.y) * walker.still;
    let moved = mesh.walk(here, to).place;
    // As fast as that took it: along a wall there is less of it left.
    going.pace = flat(moved.point - here.point) / walker.still;
    if going.is_character {
        return Act::Walk {
            velocity: going.pace,
            speed: walker.speed,
        };
    }
    if velocity == DVec2::ZERO {
        return Act::Nothing;
    }
    going.place = Some(moved);
    Act::Place {
        at: moved.point + DVec3::Y * going.lift,
        facing: if wanted == DVec2::ZERO {
            DVec2::ZERO
        } else {
            velocity
        },
    }
}

/// The way is walked: arrived, unless it only led near.
fn end_of_way(going: &mut Going) {
    // Following, a new way is on its way when the target has moved on.
    if going.search.is_some() {
        return;
    }
    let near = going.route.as_ref().is_some_and(|route| route.path.partial);
    going.stands = true;
    going.end(if near {
        Status::Failed("there is no way there".into())
    } else {
        Status::Arrived
    });
}

/// Say how it ended, the frame it does: a moving agent has a goal.
fn report(walker: &mut Walker, events: &mut Vec<Event>) {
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

/// The transform, under its parent, that puts an object that stands at `pose`
/// at `at`, turned by at most `most` degrees to `facing`.
fn put(
    world: &World,
    object: Entity,
    mut pose: TransformValue,
    has_parent: bool,
    at: DVec3,
    facing: DVec2,
    most: f32,
) -> TransformValue {
    pose.position = at.to_array();
    if facing.length() > 0.01 {
        let wanted = (-facing.x).atan2(-facing.y).to_degrees() as f32;
        let turn = (wanted - pose.rotation[1] + 180.0).rem_euclid(360.0) - 180.0;
        pose.rotation[1] += turn.clamp(-most, most);
    }
    if has_parent {
        pose = local_for_entity(world, object, pose);
    }
    pose
}

/// Ask a character to walk.
fn walk(world: &mut World, owner: Entity, velocity: DVec2, speed: f64) {
    if velocity.length() < 0.01 || speed <= 0.0 {
        return;
    }
    let mut set = |property: &str, value: serde_json::Value| {
        if let Err(error) = set_component_property(world, owner, CHARACTER, 0, property, value) {
            tracing::warn!("nav agent: {CHARACTER}.{property}: {error}");
        }
    };
    // The character walks at its own speed: this one's, while it is sent
    // somewhere.
    set("walk_speed", json!(speed));
    let share = velocity / speed;
    set("world_input", json!([share.x, 0.0, share.y]));
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}
