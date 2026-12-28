//! Agents whose body another plugin moves (`npcs_api`): a vehicle drives, it
//! is not walked. The way is found here and gone along by the owner of the
//! body; what a behavior sees of it (goal, status, events) is as for walking.
//!
//! Such an agent takes no part in walking: it is not moved, steered among
//! others or sent back to its place.

use std::collections::HashSet;
use std::sync::Arc;

use atomic_refcell::AtomicRefMut;
use glam::DVec3;
use npcs_api::{Body, Mover, Order, Progress, movers};
use npcs_nav::follow::Way;
use parking_lot::RwLock;
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::queue_component_event;

use super::search::LOOK_AGAIN;
use super::{
    ARRIVED, COULD_NOT_REACH, Event, Goal, Going, MoverPath, NavAgentComponent, OnItsWay, Status,
    is_own, position,
};
use crate::navigation::Navigation;
use crate::open::Movement;

/// How far a goal moves before the way to it is found again, metres.
const MOVED: f64 = 2.0;
/// Times its reach that a body gets off its way before a new one is found.
const OFF: f64 = 4.0;
/// A point of a way is passed at least this near, metres.
const NEAR: f64 = 1.5;

/// The way of a driven agent, in the world.
pub(super) struct Plan {
    pub way: Way,
    /// The goal it was found for.
    goal: DVec3,
    /// It only leads near the goal.
    partial: bool,
    /// What it was found in, the navmeshes or open space, as it was then; 0 for
    /// a straight line.
    level: u64,
}

/// A mover and the agents on its bodies.
pub(super) struct Driver {
    mover: Arc<dyn Mover>,
    agents: Vec<(Entity, Body)>,
}

/// Note which agents have a body that is moved for them, this frame, and which
/// of the others fly or swim.
pub(super) fn mark(world: &World) -> (Vec<Driver>, Vec<Entity>) {
    let mut claimed = HashSet::new();
    let mut drivers = Vec::new();
    let mut bodies = Vec::new();
    for mover in movers(world) {
        bodies.clear();
        mover.bodies(world, &mut bodies);
        let mut agents = Vec::new();
        for &body in &bodies {
            let agent = attachments::instances(world, body.object)
                .into_iter()
                .find(|&at| {
                    world.get::<NavAgentComponent>(at).is_some()
                        && world.get::<OnItsWay>(at).is_some()
                });
            if let Some(instance) = agent
                && claimed.insert(instance)
            {
                agents.push((instance, body));
            }
        }
        drivers.push(Driver { mover, agents });
    }
    let mut afloat = Vec::new();
    for (instance, (going, agent)) in world.query::<(&OnItsWay, &NavAgentComponent)>() {
        let is_claimed = claimed.contains(&instance);
        let is_afloat = !is_claimed && agent.movement != Movement::Walking;
        if is_afloat {
            afloat.push(instance);
        }
        let is_driven = is_claimed || is_afloat;
        let mut going = going.0.borrow_mut();
        if going.driven != is_driven {
            going.set_driven(is_driven);
        }
        if !is_afloat && going.afloat.is_some() {
            going.set_driven(is_driven);
        }
    }
    (drivers, afloat)
}

impl Going {
    /// Forget what was known of the other way of moving.
    fn set_driven(&mut self, driven: bool) {
        self.driven = driven;
        (self.route, self.search, self.crossing, self.plan) = (None, None, None, None);
        (self.place, self.before, self.post) = (None, None, None);
        (self.point, self.afloat) = (None, None);
        self.waits_at = None;
        (self.since, self.stands, self.is_stage) = (LOOK_AGAIN, false, false);
        (self.returning, self.revision) = (false, 0);
        (self.wanted, self.chosen, self.pace) = Default::default();
        self.velocity = Default::default();
    }
}

/// Have every mover move its agents a frame on.
pub(super) fn drive(
    world: &mut World,
    drivers: Vec<Driver>,
    navigation: Option<&Arc<RwLock<Navigation>>>,
    seconds: f32,
) {
    let mut events = Vec::new();
    for driver in drivers {
        let mut orders = Vec::new();
        let mut who = Vec::new();
        {
            let navigation = navigation.map(|navigation| navigation.read());
            for &(instance, body) in &driver.agents {
                let order = order(
                    world,
                    navigation.as_deref(),
                    instance,
                    body,
                    seconds,
                    &mut events,
                );
                if let Some(order) = order {
                    orders.push(order);
                    who.push(instance);
                }
            }
        }
        let mut said = Vec::with_capacity(orders.len());
        driver.mover.drive(world, &orders, &mut said);
        for (instance, progress) in who.into_iter().zip(said) {
            let Some(going) = world.get::<OnItsWay>(instance) else {
                continue;
            };
            let mut going = going.0.borrow_mut();
            let is_partial = going.plan.as_ref().is_some_and(|plan| plan.partial);
            let status = match progress {
                Progress::Moving => continue,
                Progress::Arrived if is_partial => Status::Failed("there is no way there".into()),
                Progress::Arrived => Status::Arrived,
                Progress::Failed(why) => Status::Failed(why),
            };
            finish(&mut going, instance, status, &mut events);
        }
    }
    for (on, name, fields) in events {
        queue_component_event(world, on, name, fields);
    }
}

fn finish(going: &mut Going, instance: Entity, status: Status, events: &mut Vec<Event>) {
    match &status {
        Status::Arrived => events.push((instance, ARRIVED, Vec::new())),
        Status::Failed(why) => {
            events.push((instance, COULD_NOT_REACH, vec![DynValue::Str(why.clone())]))
        }
        Status::Idle | Status::Moving => {}
    }
    going.end(status);
    going.reported = true;
}

/// What the agent of `instance` asks of its mover now; `None` when it is not
/// going anywhere, or not yet.
fn order(
    world: &World,
    navigation: Option<&Navigation>,
    instance: Entity,
    body: Body,
    seconds: f32,
    events: &mut Vec<Event>,
) -> Option<Order> {
    let agent = world.get::<NavAgentComponent>(instance)?;
    if !attachments::is_enabled(world, instance) || !is_own(world, body.object) {
        return None;
    }
    let mut going: AtomicRefMut<Going> = world.get::<OnItsWay>(instance)?.0.borrow_mut();
    let goal = match going.goal? {
        Goal::Point(point) => point,
        Goal::Object(object) => match position(world, object) {
            Some(at) => at,
            None => {
                let why = Status::Failed("what it follows is gone".into());
                finish(&mut going, instance, why, events);
                return None;
            }
        },
    };
    let at = position(world, body.object)?;
    let up = navigation.map_or(DVec3::Y, |navigation| navigation.planets.up(at));
    let near = f64::from(body.reach).max(NEAR);
    let open = || {
        let navigation = navigation?;
        let number = navigation.open_at(&agent.body, false, at)?;
        Some(&navigation.open[number])
    };
    let (open, up) = match agent.mover_path {
        MoverPath::Open => (open(), DVec3::ZERO),
        _ => (None, up),
    };
    let level = match (agent.mover_path, navigation) {
        (MoverPath::Navmesh, Some(navigation)) => navigation.level(),
        (MoverPath::Open, _) => open.map_or(0, |open| open.version),
        _ => 0,
    };
    going.since += seconds;
    let is_stale = going.plan.as_ref().is_none_or(|plan| {
        plan.goal.distance(goal) > MOVED
            || plan.level != level
            || plan.way.aside(at, up) > near * OFF
    });
    if is_stale && going.since >= LOOK_AGAIN {
        going.since = 0.0;
        let found = if agent.mover_path == MoverPath::Straight {
            Way::new(vec![at, goal]).map(|way| (way, false))
        } else if agent.mover_path == MoverPath::Open {
            // It is built around it in a moment.
            let open = open?;
            let ground = &open.ground;
            let [from, to] = [at, goal].map(|at| open.middle(ground.to_space(at)));
            match open.space.flight(from, to) {
                Ok(flight) => {
                    let points = flight.points.iter();
                    let points = points.map(|&at| ground.to_world(open.foot(at)));
                    Way::new(points.collect()).map(|way| (way, flight.partial))
                }
                Err(why) => {
                    let why = Status::Failed(why.to_string());
                    finish(&mut going, instance, why, events);
                    return None;
                }
            }
        } else {
            let route = navigation.map(|navigation| navigation.route(&agent.body, at, goal));
            match route {
                Some(Ok(route)) => {
                    let points = &route.points;
                    if points.iter().any(|point| point.crossing.is_some()) {
                        let why = "the way goes over a link, which only those who walk take";
                        finish(&mut going, instance, Status::Failed(why.into()), events);
                        return None;
                    }
                    let way = Way::new(points.iter().map(|point| point.point).collect());
                    way.map(|way| (way, route.partial))
                }
                // Its ground may be there in a moment.
                Some(Err(_)) if navigation.is_some_and(Navigation::is_arriving) => None,
                Some(Err(why)) => {
                    let why = Status::Failed(why.to_string());
                    finish(&mut going, instance, why, events);
                    return None;
                }
                None => {
                    let why = Status::Failed("the level has no navmesh".into());
                    finish(&mut going, instance, why, events);
                    return None;
                }
            }
        };
        if let Some((way, partial)) = found {
            going.plan = Some(Box::new(Plan {
                way,
                goal,
                partial,
                level,
            }));
        }
    }
    let running = going.trip.running.unwrap_or(agent.running);
    let stop_within = going.trip.stop_within.unwrap_or(agent.stop_within);
    let aim = going.plan.as_mut()?.way.advance(at, near, up);
    Some(Order {
        object: body.object,
        goal,
        next: aim.next,
        then: aim.then,
        left: aim.left,
        speed: agent.speed(running),
        stop_within: stop_within.max(0.05),
        seconds,
    })
}
