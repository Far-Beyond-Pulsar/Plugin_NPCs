//! Agents that fly or swim: along ways through open space ([`crate::open`]),
//! clear of what is solid and of each other in every direction.
//!
//! What a behavior sees of it is as for walking. They take no part in that: like
//! a body that another plugin moves they are left out of it ([`super::driven`]).

use atomic_refcell::AtomicRefMut;
use glam::{DQuat, DVec3};
use npcs_nav::TileKey;
use npcs_nav::current;
use npcs_nav::follow::Way;
use npcs_nav::open::{Flock, Flyer};
use pulsar_events::gamma::DynValue;
use pulsar_liquids::Liquids;
use pulsar_scene_model::TransformValue;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::{local_for_entity, write_transforms};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::Placement;
use pulsar_world_registry::queue_component_event;
use rayon::iter::{IntoParallelRefIterator, IntoParallelRefMutIterator, ParallelIterator};

use super::search::{LOOK_AGAIN, in_time};
use super::turns::Slot;
use super::{
    ARRIVED, CHARACTER, COULD_NOT_REACH, Event, FOLLOW, GIVE_UP, GIVE_UP_IN_A_CROWD, Goal, Going,
    NavAgentComponent, OnItsWay, Others, Status, has_class, position, post, stands,
};
use crate::navigation::Navigation;
use crate::open::{Open, along, tiles};
use crate::planets::rotation;

/// A point of a way is passed at least this near, metres.
const PASS: f64 = 0.25;
/// Seconds of its way in which it looks round the next corner.
const CORNER: f64 = 1.5;
/// The share of its acceleration that it brakes with: it has some left to keep
/// clear of others.
const BRAKES: f64 = 0.7;
/// How far others are looked for, metres.
const REACH: f64 = 8.0;
/// Bodies keep so much more than their size from each other.
const BERTH: f64 = 1.15;
/// Slower than this share of what it wants, an agent gets nowhere.
const SLOW: f64 = 0.25;
/// Seconds in which it is clear of a corner that it would catch on.
const CLEAR: f64 = 0.2;
/// The slowest it goes on its way, m/s.
const LEAST: f64 = 0.3;

/// What an agent in open space has besides. Its places are in the space of what
/// it is over ([`crate::planets::Ground`]), and those of its middle.
pub(super) struct Afloat {
    velocity: DVec3,
    /// Where it was put last, in the world, and where that is in space.
    world: DVec3,
    at: DVec3,
    /// Of the planet it was at then, and where that was.
    planet: Option<Entity>,
    then: Placement,
    /// Half its height: how far its object is under its middle.
    half: f64,
    way: Option<Found>,
}

struct Found {
    way: Way,
    goal: DVec3,
    /// It only leads near the goal.
    partial: bool,
    /// Those it goes through, and of the open space, as it was last seen that
    /// all of it is open.
    tiles: Vec<TileKey>,
    version: u64,
}

impl Afloat {
    /// The points ahead, in the world: where its object will be.
    pub fn ahead(&self) -> Vec<DVec3> {
        let Some(found) = &self.way else {
            return Vec::new();
        };
        let up = |at: DVec3| match self.planet {
            Some(_) => at.normalize_or_zero(),
            None => DVec3::Y,
        };
        let ahead = found.way.ahead().iter();
        let ahead = ahead.map(|&at| self.then.to_world(at - up(at) * self.half));
        ahead.collect()
    }
}

/// One of them, this frame.
struct Floater<'w> {
    instance: Entity,
    owner: Entity,
    agent: &'w NavAgentComponent,
    going: AtomicRefMut<'w, Going>,
    pose: TransformValue,
    has_parent: bool,
    /// The open space it is in; `None` until there is any.
    open: Option<&'w Open>,
    at: DVec3,
    /// Where its middle is to go.
    goal: Option<DVec3>,
    speed: f64,
    close: f64,
    /// How far under the surface its middle is to come up to at most, below
    /// where it is.
    sinks: f64,
    /// How what it swims in flows, in space.
    flow: DVec3,
    then: Placement,
    moved: Option<TransformValue>,
    event: Option<Event>,
}

/// Move all of `flying` a frame on.
pub(super) fn drive(world: &mut World, flying: &[Entity], navigation: &Navigation, seconds: f32) {
    if flying.is_empty() {
        return;
    }
    profiling::profile_scope!("NPCs::OpenSpaceAgents");
    let (moves, events) = {
        let world = &*world;
        let floaters = flying.par_iter();
        let floaters = floaters.filter_map(|&instance| Floater::new(world, navigation, instance));
        let mut floaters: Vec<Floater> = floaters.collect();
        find_ways(&mut floaters);
        keep_wet(world, &mut floaters);
        let everyone = {
            let together = &mut *navigation.together.lock();
            everyone(
                navigation,
                &floaters,
                &together.turns.slots,
                &together.others,
            )
        };
        // Where those who stand were sent.
        let stand_for = |one: &Floater| one.going.stands.then_some(one.going.aim);
        let stand_for: Vec<Option<DVec3>> = floaters.iter().map(stand_for).collect();
        let mut numbered: Vec<_> = floaters.iter_mut().enumerate().collect();
        numbered.par_iter_mut().for_each(|(who, floater)| {
            floater.go(*who, &everyone, &stand_for, f64::from(seconds));
        });
        let moves: Vec<(Entity, TransformValue)> = (floaters.iter())
            .filter_map(|one| {
                let pose = one.moved?;
                let pose = if one.has_parent {
                    local_for_entity(world, one.owner, pose)
                } else {
                    pose
                };
                Some((one.owner, pose))
            })
            .collect();
        let events = floaters.iter_mut().filter_map(|one| one.event.take());
        (moves, events.collect::<Vec<Event>>())
    };
    write_transforms(world, &moves);
    for (on, name, fields) in events {
        queue_component_event(world, on, name, fields);
    }
}

impl<'w> Floater<'w> {
    fn new(world: &'w World, navigation: &'w Navigation, instance: Entity) -> Option<Self> {
        let agent = world.get::<NavAgentComponent>(instance)?;
        let owner = attachments::owner_of(world, instance)?;
        if !attachments::is_enabled(world, instance) || !super::is_own(world, owner) {
            return None;
        }
        let mut going = world.get::<OnItsWay>(instance)?.0.borrow_mut();
        let (pose, has_parent) = stands(world, owner)?;
        let here = DVec3::from_array(pose.position);
        if !here.is_finite() {
            return None;
        }
        let swims = tiles::swims(agent)?;
        let open = navigation.open_at(&agent.body, swims, here);
        let open = open.map(|number| &navigation.open[number]);
        let mut floater = Self {
            instance,
            owner,
            agent,
            pose,
            has_parent,
            open,
            at: here,
            goal: None,
            speed: agent
                .speed(going.trip.running.unwrap_or(agent.running))
                .into(),
            close: going
                .trip
                .stop_within
                .unwrap_or(agent.stop_within)
                .max(0.05)
                .into(),
            sinks: 0.0,
            flow: DVec3::ZERO,
            then: Placement::IDENTITY,
            moved: None,
            event: None,
            going: {
                if going.afloat.is_none() {
                    going.is_character = has_class(world, owner, CHARACTER);
                }
                going
            },
        };
        if floater.going.is_character {
            let why = "it has a Character, which walks: one that flies or swims has none";
            floater.end(Status::Failed(why.into()));
            return Some(floater);
        }
        if let Some(open) = open {
            floater.look(world, open);
        }
        Some(floater)
    }

    /// See where it is in `open`, and where it is to go.
    fn look(&mut self, world: &World, open: &Open) {
        let (ground, going) = (&open.ground, &mut *self.going);
        let here = DVec3::from_array(self.pose.position);
        let planet = open.kind.planet();
        if going
            .afloat
            .as_ref()
            .is_some_and(|known| known.planet != planet)
        {
            // What it knew was of another place.
            (going.afloat, going.point, going.post) = (None, None, None);
            going.since = LOOK_AGAIN;
        }
        let new = || {
            Box::new(Afloat {
                velocity: DVec3::ZERO,
                world: DVec3::NAN,
                at: DVec3::ZERO,
                planet,
                then: ground.at,
                half: open.half(),
                way: None,
            })
        };
        let afloat = going.afloat.get_or_insert_with(new);
        if afloat.world != here {
            // Something else put it there.
            (afloat.world, afloat.then) = (here, ground.at);
            afloat.at = open.middle(ground.to_space(here));
        }
        (self.at, self.then) = (afloat.at, afloat.then);
        let foot = match going.goal {
            None => return,
            Some(Goal::Point(point)) => *going.point.get_or_insert(ground.to_space(point)),
            Some(Goal::Object(object)) => match position(world, object) {
                Some(at) => ground.to_space(at),
                None => {
                    self.end(Status::Failed("what it follows is gone".into()));
                    return;
                }
            },
        };
        self.goal = Some(open.middle(foot));
    }

    fn end(&mut self, status: Status) {
        let going = &mut *self.going;
        if going.goal.is_none() {
            return;
        }
        going.end(status);
        if let Some(afloat) = &mut going.afloat {
            afloat.way = None;
        }
        self.goal = None;
        if std::mem::replace(&mut going.reported, true) {
            return;
        }
        self.event = match &going.status {
            Status::Arrived => Some((self.instance, ARRIVED, Vec::new())),
            Status::Failed(why) => {
                let why = DynValue::Str(why.clone());
                Some((self.instance, COULD_NOT_REACH, vec![why]))
            }
            Status::Idle | Status::Moving => None,
        };
    }

    /// Whether it has to look at its way: it has none, or it leads elsewhere.
    fn is_due(&mut self) -> bool {
        let (Some(goal), Some(open), Some(afloat)) = (self.goal, self.open, &self.going.afloat)
        else {
            return false;
        };
        if self.going.since < LOOK_AGAIN {
            return false;
        }
        let is_due = afloat.way.as_ref().is_none_or(|found| {
            let moved = found.goal.distance(goal);
            moved > FOLLOW.max(goal.distance(self.at) * 0.05)
                || self.has_changed(open, found)
                || !open.space.is_clear(self.at, found.way.ahead()[0])
        });
        if !is_due {
            self.going.since = 0.0;
        }
        is_due
    }

    /// Whether what `found` goes through is not as it was then. For one that
    /// leads only near its goal, anything may be the rest of the way.
    fn has_changed(&self, open: &Open, found: &Found) -> bool {
        if found.partial {
            found.version != open.version
        } else {
            open.has_changed(&found.tiles, found.version)
        }
    }

    /// Find its way, unless the one it has is as good.
    fn find_way(&mut self) {
        let (Some(goal), Some(open)) = (self.goal, self.open) else {
            return;
        };
        self.going.since = 0.0;
        let at = self.at;
        let Some(afloat) = &mut self.going.afloat else {
            return;
        };
        if let Some(found) = &mut afloat.way {
            let mut from = at;
            let is_open = found.way.ahead().iter().all(|&next| {
                let from = std::mem::replace(&mut from, next);
                open.space.is_clear(from, next)
            });
            if is_open && !found.partial && found.goal.distance(goal) <= FOLLOW {
                found.version = open.version;
                return;
            }
        }
        match open.space.flight(at, goal) {
            Ok(flight) => {
                let mut tiles = Vec::new();
                along(
                    &open.ground.grid,
                    at,
                    &flight.points,
                    f64::INFINITY,
                    |key, _| {
                        if !tiles.contains(&key) {
                            tiles.push(key);
                        }
                    },
                );
                let way = Way::new(flight.points);
                afloat.way = way.map(|way| Found {
                    way,
                    tiles,
                    goal,
                    partial: flight.partial,
                    version: open.version,
                });
            }
            Err(why) => self.end(Status::Failed(why.to_string())),
        }
    }

    /// The velocity in space that takes it along its way.
    fn wanted(&mut self) -> DVec3 {
        let (Some(open), Some(_)) = (self.open, self.goal) else {
            return DVec3::ZERO;
        };
        let (at, speed) = (self.at, self.speed);
        let (space, grid) = (&open.space, &open.ground.grid);
        let brakes = f64::from(self.agent.acceleration.max(0.1)) * BRAKES;
        let radius = f64::from(open.kind.radius);
        let Some(found) = (self.going.afloat.as_mut()).and_then(|known| known.way.as_mut()) else {
            return DVec3::ZERO;
        };
        let aim = loop {
            let aim = found.way.advance(at, PASS, DVec3::ZERO);
            // Round a corner as soon as it sees what is behind it.
            let is_near = aim.next != aim.then && at.distance(aim.next) < speed * CORNER + radius;
            if !(is_near && space.is_clear(at, aim.then)) {
                break aim;
            }
            found.way.pass();
        };
        // In time to stand still at the end, and slow enough for the bend.
        let mut most = (2.0 * brakes * aim.left).sqrt().min(aim.left / 0.3);
        let to = grid.distance(at, aim.next);
        if aim.next != aim.then {
            let (before, after) = (aim.next - at, aim.then - aim.next);
            let turn = before.angle_between(after) * 0.5;
            // The circle that leaves the corner by so much.
            let round = (PASS + radius) * turn.cos() / (1.0 - turn.cos()).max(1e-6);
            most = most.min((brakes * (round.max(0.0) + 2.0 * to)).sqrt());
        }
        let ahead = grid.between(at, aim.next, (1.0 / to.max(1e-9)).min(1.0));
        let way = (ahead - at).normalize_or_zero();
        let wanted = way * most.max(LEAST).min(self.pace(way));
        // Not into what nobody has looked at yet.
        let soon = at + way * (wanted.length() * 0.5 + radius).min(to);
        if space.is_open(soon).is_none() {
            return DVec3::ZERO;
        }
        // Its way touches the corners it goes round. Where it is a bit off and
        // would catch on one, it goes clear of that first: of two edges at once
        // where it is in the corner between them.
        let soon = at + way * (speed * 0.5).max(PASS).min(to);
        if !space.is_clear(at, soon) {
            let [up, x, z] = grid.frame(at);
            let sides = [up, -up, x, -x, z, -z];
            let corners = sides.iter().enumerate().flat_map(|(n, &one)| {
                let others = sides[n + 1..].iter().map(move |&other| one + other);
                others.filter_map(DVec3::try_normalize)
            });
            for off in [0.1, 0.3] {
                for aside in sides.into_iter().chain(corners.clone()) {
                    let (from, to) = (at + aside * off, soon + aside * off);
                    if aside.dot(way) < 0.9 && space.is_clear(at, from) && space.is_clear(from, to)
                    {
                        return aside * (off / CLEAR).clamp(LEAST, speed);
                    }
                }
            }
        }
        wanted
    }

    /// How fast it gets along `way` at its speed.
    fn pace(&self, way: DVec3) -> f64 {
        if self.flow == DVec3::ZERO {
            return self.speed;
        }
        current::pace(way, self.speed, self.flow).max(LEAST)
    }

    /// Go a frame on.
    fn go(&mut self, who: usize, everyone: &Flock, stand_for: &[Option<DVec3>], seconds: f64) {
        let Some(open) = self.open.filter(|_| !self.going.is_character) else {
            return;
        };
        let (ground, space) = (&open.ground, &open.space);
        let radius = f64::from(open.kind.radius);
        self.going.since += seconds as f32;
        let mut is_waiting = false;
        let mut wanted = self.wanted();
        if let Some(found) = self.found() {
            let (end, partial, version) = (found.way.end(), found.partial, found.version);
            let left = self.at.distance(end);
            let sent = self.going.slow >= 1.5;
            let near = left < radius * 3.0 + self.close;
            let joins = || {
                let touching = everyone.touching(who, radius);
                touching.into_iter().any(|other| {
                    let stands = stand_for.get(other).copied().flatten();
                    stands.is_some_and(|at| at.distance(end) <= FOLLOW)
                })
            };
            if left <= self.close || sent && (near || joins()) {
                if partial && version != open.version {
                    // The rest of the way may be there in a moment.
                    self.going.since = LOOK_AGAIN;
                } else {
                    (self.going.aim, self.going.stands) = (end, true);
                    self.end(if partial {
                        Status::Failed("there is no way there".into())
                    } else {
                        Status::Arrived
                    });
                }
                wanted = DVec3::ZERO;
            }
            is_waiting = wanted == DVec3::ZERO;
        } else if self.goal.is_none() && self.agent.returns_to_place {
            let foot = open.foot(self.at);
            let to_world = |foot: DVec3| ground.to_world(open.middle(foot));
            let is_free = |foot| everyone.is_free(who, to_world(foot), radius);
            post::keep(&mut self.going, ground, foot, self.close, seconds, is_free);
        }
        if self.goal.is_some() {
            self.going.stands = false;
        }

        let turn = match ground.planet {
            Some(_) => ground.at.rotation,
            None => DQuat::IDENTITY,
        };
        let known = |going: &Going| going.afloat.as_ref().map(|known| known.velocity);
        let before = known(&self.going).unwrap_or_default();
        let (mut chosen, mut shove) = (wanted, DVec3::ZERO);
        let speed = self.speed.max(LEAST);
        let fastest = speed + self.flow.length();
        if self.agent.avoids_others {
            let most = fastest;
            let walls = || {
                let [up, x, z] = ground.grid.frame(self.at);
                let far = most.max(before.length());
                [up, -up, x, -x, z, -z].map(|way| {
                    let open = space.open_until(self.at, self.at + way * far);
                    (turn * way, open * far)
                })
            };
            let steered = everyone.steer(who, turn * wanted, most, walls);
            chosen = turn.inverse() * steered;
            shove = turn.inverse() * everyone.shove(who);
        }
        if self.flow != DVec3::ZERO {
            chosen = current::carried(chosen, speed, self.flow);
        }
        let most = f64::from(self.agent.acceleration.max(0.1)) * seconds;
        let mut velocity = before + (chosen - before).clamp_length_max(most);
        let mut step = (velocity + shove) * seconds;
        if self.sinks > 0.0 {
            let sinks = self.sinks.min(self.speed.max(1.0) * seconds);
            step -= ground.up(self.at) * (sinks + step.dot(ground.up(self.at)).max(0.0));
        }
        let from = self.at;
        self.at = match space.is_open(from) {
            Some(true) if step.length_squared() > 1e-16 => slide(open, from, step),
            // What is solid came to where it is.
            Some(false) => {
                let out = space.nearest(from, open.half() + radius * 8.0);
                let out = out.map_or(DVec3::ZERO, |out| out - from);
                from + out.clamp_length_max(self.speed.max(1.0) * seconds)
            }
            _ => from,
        };
        if self.at.distance(from + step) > 1e-6 {
            // As fast as that took it: along a wall there is less of it left.
            velocity = (self.at - from) / seconds - shove;
            velocity = velocity.clamp_length_max(self.speed + self.flow.length());
        }
        let mut went = (self.at - from).length() / seconds;
        if self.flow != DVec3::ZERO {
            // To be carried off is not to get on.
            went = (self.at - from).dot(wanted.normalize_or_zero()) / seconds;
        }
        self.patience(who, everyone, wanted, went, is_waiting, seconds);
        self.put(open, velocity, wanted != DVec3::ZERO, seconds);
    }

    fn found(&self) -> Option<&Found> {
        self.goal?;
        self.going.afloat.as_ref()?.way.as_ref()
    }

    /// Give up when it has got nowhere for long.
    fn patience(
        &mut self,
        who: usize,
        everyone: &Flock,
        wanted: DVec3,
        went: f64,
        is_waiting: bool,
        seconds: f64,
    ) {
        let going = &mut *self.going;
        if self.goal.is_none() || is_waiting {
            return;
        }
        going.slow = if went < wanted.length() * SLOW {
            going.slow + seconds
        } else {
            (going.slow - seconds * 2.0).max(0.0)
        };
        going.stuck = if going.slow < 2.0 {
            0.0
        } else if everyone.touching(who, 1.0).is_empty() {
            going.stuck + seconds as f32
        } else {
            going.stuck + seconds as f32 * (GIVE_UP / GIVE_UP_IN_A_CROWD)
        };
        if going.stuck > GIVE_UP {
            let why = if self.flow.length() >= self.speed.max(LEAST) {
                "the current is too strong"
            } else {
                "something is in the way"
            };
            self.end(Status::Failed(why.into()));
        }
    }

    /// Put its object where it is now.
    fn put(&mut self, open: &Open, velocity: DVec3, turns: bool, seconds: f64) {
        let ground = &open.ground;
        let most = self.agent.turn_rate.max(0.0) * seconds as f32;
        let up = ground.up(self.at);
        // It swims against a current that it is held by.
        let swims = velocity - self.flow;
        let facing = match swims.reject_from_normalized(up) {
            way if turns && way.length() > 0.05 => way,
            _ => DVec3::ZERO,
        };
        let nose = |pose: &TransformValue, turn: DQuat, up: DVec3| {
            let ahead = turn.inverse() * (rotation(pose) * DVec3::NEG_Z);
            ahead.dot(up).clamp(-1.0, 1.0).asin().to_degrees() as f32
        };
        let turn = |at: &Placement| match ground.planet {
            Some(_) => at.rotation,
            None => DQuat::IDENTITY,
        };
        let before = nose(&self.pose, turn(&self.then), up);
        let climb = if turns && swims.length() > 0.1 {
            swims
                .normalize()
                .dot(up)
                .clamp(-1.0, 1.0)
                .asin()
                .to_degrees() as f32
        } else {
            0.0
        };
        let leans = self.agent.leans.clamp(0.0, 89.0);
        let climb = before + (climb.clamp(-leans, leans) - before).clamp(-most, most);
        let foot = open.foot(self.at);
        let mut upright = self.pose;
        if ground.planet.is_none() {
            upright.rotation[0] = 0.0;
        }
        let mut pose = ground.put(self.then, upright, foot, facing, most);
        if climb.abs() > 1e-3 {
            lean(&mut pose, climb, ground.planet.is_some());
        }
        if let Some(afloat) = &mut self.going.afloat {
            (afloat.at, afloat.velocity, afloat.then) = (self.at, velocity, ground.at);
            afloat.world = DVec3::from_array(pose.position);
        }
        if (pose.position, pose.rotation) != (self.pose.position, self.pose.rotation) {
            self.moved = Some(pose);
        }
    }
}

/// Turn what stands upright so that its nose is `degrees` up.
fn lean(pose: &mut TransformValue, degrees: f32, is_round: bool) {
    if !is_round {
        pose.rotation[0] = degrees;
        return;
    }
    let turn = rotation(pose) * DQuat::from_rotation_x(f64::from(degrees).to_radians());
    crate::planets::set_rotation(pose, turn);
}

/// Where a step from `from` ends that goes along what is in its way.
fn slide(open: &Open, from: DVec3, step: DVec3) -> DVec3 {
    let space = &open.space;
    let go = |from: DVec3, step: DVec3| {
        let share = space.open_until(from, from + step);
        // Not onto the side of what it met.
        let share = if share < 1.0 {
            (share - 1e-4 / step.length().max(1e-4)).max(0.0)
        } else {
            share
        };
        (from + step * share, share)
    };
    let (at, share) = go(from, step);
    if share >= 1.0 {
        return at;
    }
    let rest = step * (1.0 - share);
    let [up, x, z] = open.ground.grid.frame(at);
    let along = |way: DVec3| way * way.dot(rest);
    let tries = [rest - along(up), along(up), along(x), along(z)];
    let ends = tries.map(|step| go(at, step).0);
    let far = |end: &DVec3| end.distance_squared(at);
    let best = ends.into_iter().max_by(|a, b| far(a).total_cmp(&far(b)));
    best.unwrap_or(at)
}

/// Find the ways of those that need one, as many as there is time for.
fn find_ways(floaters: &mut [Floater]) {
    profiling::profile_scope!("NPCs::OpenWays");
    let due = floaters
        .par_iter_mut()
        .filter_map(|one| one.is_due().then_some(one));
    let mut due: Vec<&mut Floater> = due.collect();
    due.sort_by(|a, b| b.going.since.total_cmp(&a.going.since));
    in_time(due, |floater| {
        floater.find_way();
        None::<()>
    });
}

/// See how what each swims in flows, and how far it has to come down to be under
/// a surface that may have sunk since its open space was looked at.
fn keep_wet(world: &World, floaters: &mut [Floater]) {
    let swims = |one: &&mut Floater| one.open.is_some_and(|open| open.kind.swims);
    let mut swimmers: Vec<&mut Floater> = floaters.iter_mut().filter(swims).collect();
    if swimmers.is_empty() {
        return;
    }
    let liquids = Liquids::of(world);
    let is_live = !liquids.live.is_empty();
    if !is_live && liquids.still.iter().all(|pool| pool.flow == DVec3::ZERO) {
        return;
    }
    let to_world = |one: &&mut Floater| {
        let open = one.open;
        open.map_or(one.at, |open| open.ground.to_world(one.at))
    };
    let points: Vec<DVec3> = swimmers.iter().map(to_world).collect();
    let mut wet = vec![None; points.len()];
    liquids.read(&points, &mut wet);
    for (one, wet) in swimmers.iter_mut().zip(wet) {
        let half = one.open.map_or(0.0, Open::half);
        if let Some(wet) = wet.filter(|_| is_live) {
            one.sinks = (half - wet.depth).max(0.0);
        }
        let flow = wet.filter(|wet| wet.depth > 0.0 && wet.flow.is_finite());
        let flow = flow.map_or(DVec3::ZERO, |wet| wet.flow);
        one.flow = match one.open.map(|open| &open.ground) {
            Some(ground) if ground.planet.is_some() => ground.at.rotation.inverse() * flow,
            _ => flow,
        };
    }
}

/// All of them by their number, and after them those who walk and are near
/// some.
fn everyone(
    navigation: &Navigation,
    floaters: &[Floater],
    walkers: &[Slot],
    others: &Others,
) -> Flock {
    let all = floaters.iter().map(|one| {
        let Some(open) = one.open else {
            return NOWHERE;
        };
        let turn = open.ground.planet.map(|_| open.ground.at.rotation);
        let velocity = one.going.afloat.as_ref().map(|known| known.velocity);
        let velocity = velocity.unwrap_or_default();
        Flyer {
            at: open.ground.to_world(one.at),
            velocity: turn.map_or(velocity, |turn| turn * velocity),
            radius: f64::from(open.kind.radius).max(open.half()) * BERTH,
            gives_way: one.agent.avoids_others,
        }
    });
    let mut near = Vec::with_capacity(walkers.len());
    let mut add = |foot: DVec3, up: DVec3, velocity: DVec3, radius: f64, height: f64| {
        near.push(Flyer {
            at: foot + up * height * 0.5,
            velocity,
            radius: radius.max(height * 0.5),
            gives_way: false,
        });
    };
    for slot in walkers {
        let (one, on) = (&slot.seen.one, &slot.seen.on);
        let mover = &one.mover;
        match on {
            None => {
                let foot = DVec3::new(mover.position.x, one.floor, mover.position.y);
                let velocity = DVec3::new(mover.velocity.x, 0.0, mover.velocity.y);
                add(foot, DVec3::Y, velocity, mover.radius, one.height);
            }
            Some(on) => {
                let Some(planet) = navigation.planets.all().get(on.planet as usize) else {
                    continue;
                };
                let up = planet.at.rotation * on.at.normalize_or_zero();
                let velocity = planet.at.rotation * on.velocity;
                add(
                    planet.at.to_world(on.at),
                    up,
                    velocity,
                    mover.radius,
                    one.height,
                );
            }
        }
    }
    for (planet, at) in others.seen.values().flatten() {
        let planet = planet.and_then(|number| navigation.planets.all().get(number as usize));
        let (foot, up) = match planet {
            None => (*at, DVec3::Y),
            Some(planet) => (
                planet.at.to_world(*at),
                planet.at.rotation * at.normalize_or_zero(),
            ),
        };
        add(foot, up, DVec3::ZERO, 0.4, 1.8);
    }
    Flock::new(all.collect(), &near, REACH)
}

const NOWHERE: Flyer = Flyer {
    at: DVec3::NAN,
    velocity: DVec3::ZERO,
    radius: 0.0,
    gives_way: false,
};
