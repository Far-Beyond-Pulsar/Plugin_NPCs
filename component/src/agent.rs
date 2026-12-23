//! Walking an object along the navmesh.
//!
//! [`move_to`] says where to; [`drive`], once a frame, finds the way, keeps
//! agents out of each other's way and moves them: a character by asking it to
//! walk, anything else by moving its object over the ground.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use engine_class_derive::{engine_class, world_component};
use glam::{DVec2, DVec3, Vec3};
use npcs_nav::avoid::{Mover, patience, patient};
use npcs_nav::mesh::PolygonId;
use npcs_nav::walk::{Onward, Route};
use npcs_nav::{Navmesh, PathProblem, Place, Search, Ways};
use pulsar_events::gamma::{DynValue, EventDescriptor, FieldType};
use pulsar_scene_model::attachments::{self, ComponentMeta, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::{
    set_world_transform, world_matrix_of, world_transform_of,
};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_script_vm::{EventDecl, EventField, Type};
use pulsar_world_registry::{
    ComponentEventRegistration, queue_component_event, set_component_property,
};
use rayon::iter::{ParallelBridge, ParallelIterator};
use serde_json::json;

use crate::components::NAV_LINK_CLASS_NAME;
use crate::navigation::{self, Navigation, REACH};

pub const NAV_AGENT_CLASS_NAME: &str = "NavAgentComponent";
const CHARACTER: &str = "CharacterComponent";

/// How long beginning the searches of a frame may take, and going on with them,
/// and how many polygons one looks at before another has its turn.
const SEARCH_BUDGET: Duration = Duration::from_millis(1);
const SEARCH_AT_ONCE: usize = 1024;
/// Seconds between looking for a better way while the level or the target
/// moves.
const LOOK_AGAIN: f32 = 0.5;
/// The same once the way being walked is gone: the ground on it was dug.
const LOOK_AGAIN_LOST: f32 = 0.05;
/// The same when the ground changed, but not where the way leads: there may be
/// a shorter one.
const LOOK_AGAIN_ELSEWHERE: f32 = 3.0;
/// How far a followed object moves before the way to it is looked for again.
const FOLLOW: f64 = 0.5;
/// Seconds of getting nowhere before giving up.
const GIVE_UP: f32 = 8.0;
/// The same among others who are also going somewhere: a queue at a door moves
/// on, and one that gives up in it closes the door for all.
const GIVE_UP_IN_A_CROWD: f32 = 60.0;
/// Seconds between looking for characters that are not agents.
const LOOK_AROUND: f32 = 0.5;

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
            stop_within: 0.3,
            avoids_others: true,
            turn_rate: 540.0,
        }
    }
}

#[world_component]
impl NavAgentComponent {}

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

/// What an agent is doing, on its component's entity.
#[derive(Default)]
struct Going {
    goal: Option<Goal>,
    trip: Trip,
    status: Status,
    route: Option<Route>,
    search: Option<Search>,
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
    crossing: Option<Crossing>,
    /// Stands where its way led, or with others who do.
    stands: bool,
    /// Whoever asked has been told how it ended.
    reported: bool,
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
    if let Some(mut going) = world.get_mut::<Going>(instance) {
        start(&mut going);
        return Ok(());
    }
    let mut going = Going::default();
    start(&mut going);
    world.insert(instance, going);
    Ok(())
}

pub fn stop(world: &mut World, instance: Entity) {
    if let Some(mut going) = world.get_mut::<Going>(instance) {
        going.end(Status::Idle);
        going.stands = false;
    }
}

pub fn status(world: &World, instance: Entity) -> Status {
    world
        .get::<Going>(instance)
        .map(|going| going.status.clone())
        .unwrap_or_default()
}

/// The points ahead of the agent of `instance`, for whoever draws them.
pub fn ahead(world: &World, instance: Entity) -> Vec<DVec3> {
    world
        .get::<Going>(instance)
        .and_then(|going| Some(going.route.as_ref()?.ahead().collect()))
        .unwrap_or_default()
}

/// Ways found to where several are going, by that polygon of that navmesh.
#[derive(Default)]
struct Shared(HashMap<(usize, PolygonId), Known>);

#[derive(Default)]
struct Known {
    ways: Ways,
    /// Seconds: the ground may offer a shorter one by now.
    age: f32,
}

/// The characters that nothing here moves, players first of all.
#[derive(Default)]
struct Others {
    since: f32,
    seen: HashMap<Entity, Option<DVec3>>,
}

struct Walker {
    instance: Entity,
    owner: Entity,
    agent: NavAgentComponent,
    going: Going,
    position: DVec3,
    radius: f64,
    height: f64,
    is_character: bool,
}

/// What to do to an object.
enum Act {
    Walk { velocity: DVec2, speed: f64 },
    Place { at: DVec3, facing: DVec2 },
    Nothing,
}

/// Move every agent that is going somewhere. Call it once a frame, before
/// characters move.
pub fn drive(world: &mut World, seconds: f32) {
    profiling::profile_scope!("NPCs::Agents");
    if seconds <= 0.0 {
        return;
    }
    let Some(navigation) = navigation::of(world) else {
        give_up(world, "the level has no navmesh");
        return;
    };
    let navigation = navigation.read();
    let mut walkers = gather(world, &navigation, seconds);
    if walkers.is_empty() {
        return;
    }
    let movers = everyone(world, &walkers, seconds);
    let home = walkers[0].instance;
    let mut shared = world.remove::<Shared>(home).unwrap_or_default();
    search(world, &navigation, &mut shared, &mut walkers, seconds);
    world.insert(home, shared);
    let mut events = Vec::new();
    let acts: Vec<Act> = (0..walkers.len())
        .map(|index| {
            step(
                &navigation,
                &mut walkers[index],
                index,
                &movers,
                f64::from(seconds),
                &mut events,
            )
        })
        .collect();
    drop(navigation);
    for (walker, act) in walkers.into_iter().zip(acts) {
        apply(world, &walker, act, seconds);
        if let Some(mut going) = world.get_mut::<Going>(walker.instance) {
            *going = walker.going;
        }
    }
    for (on, name, fields) in events {
        queue_component_event(world, on, name, fields);
    }
}

fn give_up(world: &mut World, why: &str) {
    let waiting: Vec<Entity> = world
        .query::<&Going>()
        .filter(|(_, going)| going.goal.is_some())
        .map(|(instance, _)| instance)
        .collect();
    for instance in waiting {
        if let Some(mut going) = world.get_mut::<Going>(instance) {
            going.end(Status::Failed(why.into()));
            going.reported = true;
        }
        queue_component_event(
            world,
            instance,
            COULD_NOT_REACH,
            vec![DynValue::Str(why.into())],
        );
    }
}

fn gather(world: &mut World, navigation: &Navigation, seconds: f32) -> Vec<Walker> {
    let found: Vec<(Entity, Entity, NavAgentComponent)> = world
        .query::<(&NavAgentComponent, &ComponentOwner, &Going)>()
        .filter(|(_, (_, link, _))| link.is_enabled())
        .map(|(instance, (agent, link, _))| (instance, link.entity(), agent.clone()))
        .collect();
    let mut walkers = Vec::with_capacity(found.len());
    for (instance, owner, mut agent) in found {
        let Some(matrix) = world_matrix_of(world, owner) else {
            continue;
        };
        let position = matrix.w_axis.truncate();
        let is_character = has_class(world, owner, CHARACTER);
        let Some(mut held) = world.get_mut::<Going>(instance) else {
            continue;
        };
        let mut going = std::mem::take(&mut *held);
        agent.running = going.trip.running.unwrap_or(agent.running);
        agent.stop_within = going.trip.stop_within.unwrap_or(agent.stop_within);
        going.velocity = going.before.map_or(DVec2::ZERO, |before| {
            flat(position - before) / f64::from(seconds)
        });
        going.before = Some(position);
        let body = navigation.body(&agent.body);
        let (radius, height) = body.map_or((0.3, 1.8), |b| {
            (f64::from(b.body.radius), f64::from(b.body.height))
        });
        if let Some(body) = body.filter(|_| going.crossing.is_none()) {
            going.place = place(&body.mesh, going.place, position, height);
            if let Some(place) = going.place {
                going.lift = position.y - place.point.y;
            }
        }
        walkers.push(Walker {
            instance,
            owner,
            agent,
            going,
            position,
            radius,
            height,
            is_character,
        });
    }
    walkers.sort_by_key(|walker| walker.instance.bits());
    walkers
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
    attachments::instances(world, owner)
        .iter()
        .any(|&instance| {
            attachments::meta(world, instance).is_some_and(|meta| meta.class_name == class)
        })
}

/// Everyone there is to keep clear of, by where they are. The walkers come
/// first, in their order.
struct Everyone {
    all: Vec<(Mover, f64)>,
    /// Where those who stand at the end of their way were sent.
    standing: Vec<Option<DVec3>>,
    /// Which of the walkers are on their way.
    going: Vec<bool>,
    cell: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
}

impl Everyone {
    fn cell_of(&self, at: DVec2) -> (i64, i64) {
        (
            (at.x / self.cell).floor() as i64,
            (at.y / self.cell).floor() as i64,
        )
    }

    /// Those around number `mine`, on its floor.
    fn around(&self, mine: usize, height: f64) -> Vec<Mover> {
        let (me, floor) = &self.all[mine];
        let (x, z) = self.cell_of(me.position);
        let mut near = Vec::new();
        for (dx, dz) in (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))) {
            for &index in self.cells.get(&(x + dx, z + dz)).into_iter().flatten() {
                let (other, at) = &self.all[index];
                if index != mine && (at - floor).abs() < height {
                    near.push(*other);
                }
            }
        }
        near
    }

    /// Whether someone else on their way is close to number `mine`.
    fn is_in_a_crowd(&self, mine: usize) -> bool {
        let (me, _) = &self.all[mine];
        let (x, z) = self.cell_of(me.position);
        (-1..=1)
            .flat_map(|dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
            .any(|cell| {
                self.cells.get(&cell).into_iter().flatten().any(|&index| {
                    let (other, _) = &self.all[index];
                    let going = self.going.get(index).copied().unwrap_or(false);
                    index != mine
                        && going
                        && other.position.distance(me.position) < (me.radius + other.radius) * 3.0
                })
            })
    }

    /// Whether number `mine` is up against someone who already stands where
    /// it was sent: a crowd sent to one point has no room on it.
    fn joins_others(&self, mine: usize, aim: DVec3) -> bool {
        let (me, _) = &self.all[mine];
        let (x, z) = self.cell_of(me.position);
        (-1..=1)
            .flat_map(|dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
            .any(|cell| {
                self.cells.get(&cell).into_iter().flatten().any(|&index| {
                    let (other, _) = &self.all[index];
                    let same = self
                        .standing
                        .get(index)
                        .copied()
                        .flatten()
                        .is_some_and(|at| at.distance(aim) <= FOLLOW);
                    index != mine
                        && same
                        && other.position.distance(me.position) < (me.radius + other.radius) * 1.5
                })
            })
    }
}

fn everyone(world: &mut World, walkers: &[Walker], seconds: f32) -> Everyone {
    let mut all: Vec<(Mover, f64)> = walkers
        .iter()
        .map(|walker| {
            let mover = Mover {
                position: flat(walker.position),
                velocity: walker.going.velocity,
                radius: walker.radius,
                gives_way: walker.agent.avoids_others && walker.going.crossing.is_none(),
            };
            (mover, walker.position.y)
        })
        .collect();
    let home = walkers[0].instance;
    let mut others = world.remove::<Others>(home).unwrap_or(Others {
        since: LOOK_AROUND,
        seen: HashMap::new(),
    });
    others.since += seconds;
    if others.since >= LOOK_AROUND {
        others.since = 0.0;
        let found: Vec<Entity> = world
            .query::<(&ComponentMeta, &ComponentOwner)>()
            .filter(|(_, (meta, link))| meta.class_name == CHARACTER && link.is_enabled())
            .map(|(_, (_, link))| link.entity())
            .collect();
        others.seen.retain(|owner, _| found.contains(owner));
        for owner in found {
            others.seen.entry(owner).or_default();
        }
    }
    for walker in walkers {
        others.seen.remove(&walker.owner);
    }
    for (&owner, before) in &mut others.seen {
        let Some(matrix) = world_matrix_of(world, owner) else {
            continue;
        };
        let position = matrix.w_axis.truncate();
        let velocity = before.map_or(DVec2::ZERO, |before| {
            flat(position - before) / f64::from(seconds)
        });
        *before = Some(position);
        all.push((
            Mover {
                position: flat(position),
                velocity,
                radius: 0.4,
                gives_way: false,
            },
            position.y,
        ));
    }
    world.insert(home, others);
    // Wide enough that whoever matters is one cell away at most.
    let widest = all
        .iter()
        .map(|(mover, _)| mover.radius)
        .fold(0.0, f64::max);
    let fastest = walkers
        .iter()
        .map(|walker| speed_of(&walker.agent))
        .fold(1.0, f64::max);
    let standing = walkers
        .iter()
        .map(|walker| walker.going.stands.then_some(walker.going.aim))
        .collect();
    let going = walkers
        .iter()
        .map(|walker| walker.going.goal.is_some())
        .collect();
    let mut everyone = Everyone {
        all,
        standing,
        going,
        cell: widest * 2.0 + fastest * 3.0,
        cells: HashMap::new(),
    };
    for index in 0..everyone.all.len() {
        let cell = everyone.cell_of(everyone.all[index].0.position);
        everyone.cells.entry(cell).or_default().push(index);
    }
    everyone
}

fn speed_of(agent: &NavAgentComponent) -> f64 {
    f64::from(
        if agent.running {
            agent.run_speed
        } else {
            agent.walk_speed
        }
        .max(0.0),
    )
}

/// Whether it is going somewhere and has no way there.
fn is_lost(navigation: &Navigation, walker: &Walker) -> bool {
    let going = &walker.going;
    let (Some(_), Some(body)) = (going.goal, navigation.body(&walker.agent.body)) else {
        return false;
    };
    match (&going.route, going.place) {
        (None, _) => true,
        (Some(route), Some(place)) => route.is_lost(&body.mesh, place),
        (Some(_), None) => false,
    }
}

/// Begin the searches that are due and go on with those under way.
fn search(
    world: &World,
    navigation: &Navigation,
    shared: &mut Shared,
    walkers: &mut [Walker],
    seconds: f32,
) {
    profiling::profile_scope!("NPCs::Paths");
    shared.0.retain(|_, known| {
        known.age += seconds;
        known.age < LOOK_AGAIN_ELSEWHERE
    });
    let mut due = Vec::new();
    for walker in walkers {
        walker.going.since += seconds;
        let Some(body) = navigation.body_index(&walker.agent.body) else {
            continue;
        };
        let lost = is_lost(navigation, walker);
        let to = search_due(world, navigation, walker, lost);
        if to.is_some() || walker.going.search.is_some() {
            due.push((lost, body, to, walker));
        }
    }
    // Those whose way is gone come first: the others walk on meanwhile. Then
    // those that wait the longest.
    due.sort_by(|(a_lost, _, _, a), (b_lost, _, _, b)| {
        (b_lost, b.going.since)
            .partial_cmp(&(a_lost, a.going.since))
            .unwrap_or(Ordering::Equal)
    });
    let mut searching = in_time(due, |(_, body, to, walker)| {
        if let Some(to) = to {
            begin_search(navigation, walker, to);
        }
        let goal = walker.going.search.as_ref()?.goal();
        Some(((body, goal), &mut walker.going))
    });

    // Of those who go to one place the first looks for a way, and the others
    // join it.
    let mut wanted: HashMap<_, usize> = HashMap::new();
    searching.retain(|(to, _)| {
        let before = wanted.entry(*to).or_default();
        *before += 1;
        *before == 1 || shared.0.contains_key(to)
    });
    let (nothing, ways) = (Ways::default(), &shared.0);
    let go_on = |(to, going): ((usize, PolygonId), &mut Going)| {
        let mesh = navigation.mesh(to.0)?;
        let ways = ways.get(&to).map_or(&nothing, |known| &known.ways);
        go_on_searching(mesh, ways, going).map(|end| (to, end))
    };
    for (to, end) in in_time(searching, go_on) {
        match end {
            Some(search) if wanted[&to] > 1 => {
                shared.0.entry(to).or_default().ways.add(&search);
            }
            Some(_) => {}
            None => {
                shared.0.remove(&to);
            }
        }
    }
}

/// Do `work` on every core with the first of `all`, as many as a frame has
/// time for, and at least with one. The answers come in no order.
fn in_time<T: Send, R: Send>(all: Vec<T>, work: impl Fn(T) -> Option<R> + Sync + Send) -> Vec<R> {
    let started = Instant::now();
    let mut all = all.into_iter();
    let first = all.next().and_then(&work);
    if all.len() == 0 {
        return first.into_iter().collect();
    }
    let mut done: Vec<R> = all
        .take_while(|_| started.elapsed() < SEARCH_BUDGET)
        .par_bridge()
        .filter_map(work)
        .collect();
    done.extend(first);
    done
}

/// Where to look for a way to now, if it is time to.
fn search_due(
    world: &World,
    navigation: &Navigation,
    walker: &mut Walker,
    lost: bool,
) -> Option<DVec3> {
    let going = &mut walker.going;
    let goal = going.goal.filter(|_| going.crossing.is_none())?;
    let body = navigation.body(&walker.agent.body)?;
    let target = match goal {
        Goal::Point(point) => Some(point),
        Goal::Object(object) => {
            world_matrix_of(world, object).map(|matrix| matrix.w_axis.truncate())
        }
    };
    let Some(target) = target else {
        going.search = None;
        return None;
    };
    let moved = target.distance(going.aim) > FOLLOW;
    let changed = going.revision != body.mesh.revision();
    let route = going.route.as_ref();
    let wait = if changed && (lost || route.is_some_and(|route| route.is_stale(&body.mesh))) {
        LOOK_AGAIN_LOST
    } else if lost || moved {
        LOOK_AGAIN
    } else if changed {
        LOOK_AGAIN_ELSEWHERE
    } else {
        return None;
    };
    // A level still being read has not all its ground yet.
    (going.search.is_none() && going.since >= wait && !navigation.is_reading()).then_some(target)
}

fn begin_search(navigation: &Navigation, walker: &mut Walker, to: DVec3) {
    let going = &mut walker.going;
    let Some(body) = navigation.body(&walker.agent.body) else {
        return;
    };
    (going.since, going.aim, going.revision) = (0.0, to, body.mesh.revision());
    match navigation.search(&walker.agent.body, walker.position, to) {
        Ok(search) => going.search = Some(search),
        Err(_) if navigation.is_arriving() => {}
        Err(problem) => going.end(Status::Failed(problem.to_string())),
    }
}

/// The search when it found a way, `None` in its place when the way it found
/// is gone already.
fn go_on_searching(mesh: &Navmesh, ways: &Ways, going: &mut Going) -> Option<Option<Search>> {
    let mut search = going.search.take()?;
    match search.step_with(mesh, ways, SEARCH_AT_ONCE) {
        Some(Ok(path)) => {
            going.route = Some(Route::new(path));
            Some(Some(search))
        }
        Some(Err(PathProblem::Changed)) => {
            // Again at once.
            (going.since, going.revision) = (LOOK_AGAIN, 0);
            Some(None)
        }
        Some(Err(problem)) => {
            going.end(Status::Failed(problem.to_string()));
            None
        }
        None => {
            going.search = Some(search);
            None
        }
    }
}

type Event = (Entity, &'static str, Vec<DynValue>);

fn step(
    navigation: &Navigation,
    walker: &mut Walker,
    index: usize,
    everyone: &Everyone,
    seconds: f64,
    events: &mut Vec<Event>,
) -> Act {
    let speed = speed_of(&walker.agent);
    let going = &mut walker.going;
    let Some(body) = navigation.body(&walker.agent.body) else {
        if going.goal.is_some() && !navigation.is_arriving() {
            going.end(Status::Failed(format!(
                "the level has no navmesh for `{}`",
                walker.agent.body
            )));
        }
        return report(walker, events, Act::Nothing);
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
        return Act::Place {
            at,
            facing: flat(way),
        };
    }
    let Some(here) = going.place else {
        if going.goal.is_some() && !navigation.is_arriving() && going.since >= LOOK_AGAIN {
            going.end(Status::Failed(PathProblem::StartOffMesh.to_string()));
        }
        return report(walker, events, Act::Nothing);
    };
    let mut wanted = DVec2::ZERO;
    if let Some(route) = going.route.as_mut().filter(|_| going.goal.is_some()) {
        let close = f64::from(walker.agent.stop_within.max(0.05));
        match route.onward(&body.mesh, here, close) {
            Onward::Walk { to, left } => {
                // In time to stand still there, when it is the last point.
                let slowing = (left / 0.3).clamp(0.3, speed.max(0.3)).min(speed);
                wanted = flat(to - here.point).normalize_or_zero() * slowing;
                // Around a goal others already stand on.
                let near = left < walker.radius * 3.0 + close;
                if going.slow >= 1.5 && (near || everyone.joins_others(index, going.aim)) {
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
                    return Act::Place {
                        at: walker.position,
                        facing: flat(to - from),
                    };
                }
            }
            Onward::There => end_of_way(going),
        }
        if going.goal.is_none() {
            wanted = DVec2::ZERO;
        }
    }
    let mut velocity = wanted;
    if walker.agent.avoids_others {
        velocity = patient(
            &everyone.all[index].0,
            wanted,
            speed,
            going.slow,
            everyone.around(index, walker.height),
            seconds,
        );
    }
    going.slow = patience(going.slow, going.velocity, wanted, seconds);
    going.stuck = if going.slow >= 2.0 {
        going.stuck + seconds as f32
    } else {
        0.0
    };
    let patience = if going.stuck > GIVE_UP && everyone.is_in_a_crowd(index) {
        GIVE_UP_IN_A_CROWD
    } else {
        GIVE_UP
    };
    if going.goal.is_some() && going.stuck > patience {
        going.end(Status::Failed("something is in the way".into()));
        velocity = DVec2::ZERO;
    }
    // Never over the rim, whoever pushes.
    let to = here.point + DVec3::new(velocity.x, 0.0, velocity.y) * seconds;
    let moved = body.mesh.walk(here, to).place;
    let act = if walker.is_character {
        Act::Walk {
            velocity: flat(moved.point - here.point) / seconds,
            speed,
        }
    } else if velocity == DVec2::ZERO {
        Act::Nothing
    } else {
        going.place = Some(moved);
        Act::Place {
            at: moved.point + DVec3::Y * going.lift,
            facing: if wanted == DVec2::ZERO {
                DVec2::ZERO
            } else {
                velocity
            },
        }
    };
    report(walker, events, act)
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
fn report(walker: &mut Walker, events: &mut Vec<Event>, act: Act) -> Act {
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
    act
}

fn apply(world: &mut World, walker: &Walker, act: Act, seconds: f32) {
    let mut set = |property: &str, value: serde_json::Value| {
        if let Err(error) =
            set_component_property(world, walker.owner, CHARACTER, 0, property, value)
        {
            tracing::warn!("nav agent: {CHARACTER}.{property}: {error}");
        }
    };
    match act {
        Act::Nothing => {}
        Act::Walk { velocity, speed } => {
            if velocity.length() < 0.01 || speed <= 0.0 {
                return;
            }
            // The character walks at its own speed: this one's, while it is
            // sent somewhere.
            set("walk_speed", json!(speed));
            let share = velocity / speed;
            set("world_input", json!([share.x, 0.0, share.y]));
        }
        Act::Place { at, facing } => {
            let Some(mut pose) = world_transform_of(world, walker.owner) else {
                return;
            };
            pose.position = at.to_array();
            if facing.length() > 0.01 {
                let wanted = (-facing.x).atan2(-facing.y).to_degrees() as f32;
                let turn = (wanted - pose.rotation[1] + 180.0).rem_euclid(360.0) - 180.0;
                let most = walker.agent.turn_rate.max(0.0) * seconds;
                pose.rotation[1] += turn.clamp(-most, most);
            }
            set_world_transform(world, walker.owner, pose);
        }
    }
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}
