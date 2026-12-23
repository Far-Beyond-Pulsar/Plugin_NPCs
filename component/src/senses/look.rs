//! Everyone's senses, on every core.
//!
//! An NPC looks and listens a few times a second, each in its turn, and a
//! frame spends only so long on it: when there are more than it has time for,
//! those who waited longest go first and nobody is left out.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use atomic_refcell::AtomicRefMut;
use glam::{DVec2, DVec3};
use npcs_nav::sight::Screens;
use npcs_nav::squares::Squares;
use physics_api::world::{Filter, Physics, Ray};
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::queue_component_event;
use rayon::prelude::*;

use super::player::{self, Players};
use super::{
    HEARD, Known, LOST, Mind, NoticeableComponent, Noticed, SENSED, SensesComponent, place,
};
use crate::navigation;

/// Seconds between two looks of one NPC.
const LOOK_EVERY: f64 = 0.15;
/// What a frame may spend on looks.
const BUDGET: Duration = Duration::from_micros(1500);
/// Lookers between two looks at the clock, and those one core takes at once.
const BATCH: usize = 256;
const TOGETHER: usize = 32;
/// An NPC minds the nearest of the enemies before it: these few at every
/// look, and as many of the others in turns.
const MINDED: usize = 24;
const NEAREST: usize = 4;
/// Those it remembers.
const KNOWN: usize = 32;
/// Noises that are kept, and for how many seconds: until all have listened.
const NOISES: usize = 1024;
const RINGS: f64 = 1.0;
/// A noise carries so many times less far through something solid.
const MUFFLED: f64 = 2.0;
/// The loudest noises it tells apart when it listens.
const LISTENED: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct Noise {
    pub at: DVec3,
    /// How far it carries, metres.
    pub reach: f32,
    pub by: Option<Entity>,
}

#[derive(Clone, Copy)]
struct Made {
    noise: Noise,
    when: f64,
    /// The team of who made it.
    team: Team,
}

/// What a level's senses share, on the first thing that has any.
#[derive(Default)]
struct Shared {
    /// Seconds of the game, by which everything here is dated.
    clock: f64,
    noises: VecDeque<Made>,
    players: Players,
}

/// A team's name as a number; 0 without one.
type Team = u64;

fn team(name: &str) -> Team {
    let name = name.trim();
    if name.is_empty() {
        return 0;
    }
    let mut hash = crate::solids::Hash::default();
    hash.write(name.as_bytes());
    hash.finish().max(1)
}

fn is_enemy(mine: Team, other: Team) -> bool {
    mine != 0 && other != 0 && mine != other
}

/// Where the level's senses are; `None` where nothing has any.
fn shared(world: &mut World) -> Option<Entity> {
    if let Some((home, _)) = world.query::<&Shared>().next() {
        return Some(home);
    }
    let home = world.query::<&SensesComponent>().next()?.0;
    // Whoever kept the time before is gone, and what is dated by it is not.
    let minds = world.query::<&Noticed>();
    let clock = minds.map(|(_, noticed)| noticed.0.borrow().next_look);
    let shared = Shared {
        clock: clock.fold(0.0, f64::max),
        ..Shared::default()
    };
    world.insert(home, shared);
    Some(home)
}

pub(super) fn clock(world: &World) -> f64 {
    let shared = world.query::<&Shared>().next();
    shared.map_or(0.0, |(_, shared)| shared.clock)
}

/// Let those who are near enough hear it.
pub fn noise(world: &mut World, noise: Noise) {
    let by = noise.by.and_then(|by| noticeable(world, by));
    let team = by.map_or(0, |by| team(&by.team));
    let home = shared(world);
    if let Some(mut shared) = home.and_then(|home| world.get_mut::<Shared>(home)) {
        let when = shared.clock;
        if shared.noises.len() == NOISES {
            shared.noises.pop_front();
        }
        shared.noises.push_back(Made { noise, when, team });
    }
}

fn noticeable(world: &World, object: Entity) -> Option<&NoticeableComponent> {
    let found = attachments::enabled_components_of::<NoticeableComponent>(world, object);
    found.first().map(|&(_, noticeable)| noticeable)
}

/// Someone to see.
struct Other {
    object: Entity,
    at: DVec3,
    eyes: DVec3,
    body: DVec3,
}

/// What everyone looks at.
struct Scene<'w> {
    world: &'w World,
    clock: f64,
    others: Vec<Other>,
    /// The teams of `others` and how high their bodies are, by where they are.
    there: Squares<(Team, f64), 8>,
    noises: Vec<Made>,
    heard: Squares<(), 8>,
    physics: Option<&'w dyn Physics>,
    ground: Option<&'w Screens>,
}

struct Looker<'w> {
    instance: Entity,
    owner: Entity,
    senses: &'w SensesComponent,
    mind: AtomicRefMut<'w, Mind>,
}

/// On whom, what, and who it is about.
type Event = (Entity, &'static str, Entity);

/// Notice what there is to notice. Call it before NPCs decide.
pub fn look(world: &mut World, seconds: f32) {
    let Some(home) = shared(world) else {
        return;
    };
    profiling::profile_scope!("NPCs::Senses");
    let players = world.get_mut::<Shared>(home);
    let players = players.map(|mut shared| std::mem::take(&mut shared.players));
    let mut players = players.unwrap_or_default();
    for object in players.new_ones(world) {
        player::make_noticeable(world, object);
    }
    let (mut before, mut clock, mut noises) = (0.0, 0.0, Vec::new());
    if let Some(mut shared) = world.get_mut::<Shared>(home) {
        before = shared.clock;
        clock = before + f64::from(seconds);
        shared.clock = clock;
        shared.players = players;
        while (shared.noises.front()).is_some_and(|made| clock - made.when > RINGS) {
            shared.noises.pop_front();
        }
        noises.extend(shared.noises.iter().copied());
    }
    let all = world.query::<&SensesComponent>();
    let mut fresh = Vec::new();
    if all.count() != world.query::<(&SensesComponent, &Noticed)>().count() {
        let all = world
            .query::<&SensesComponent>()
            .map(|(instance, _)| instance);
        fresh.extend(all.filter(|&instance| world.get::<Noticed>(instance).is_none()));
    }
    for (index, &instance) in fresh.iter().enumerate() {
        // Spread over the frames, so that a crowd does not look all at once.
        let wait = (index % 16) as f64 / 16.0 * LOOK_EVERY;
        world.insert(instance, Noticed::new(clock + wait, before));
    }
    for (on, name, who) in everyone(world, clock, noises) {
        queue_component_event(world, on, name, vec![DynValue::U64(who.bits())]);
    }
}

/// The looks of a frame, and what they lead to.
fn everyone(world: &World, clock: f64, noises: Vec<Made>) -> Vec<Event> {
    let mut due: Vec<Looker> = world
        .query::<(&SensesComponent, &ComponentOwner, &Noticed)>()
        .filter_map(|(instance, (senses, link, noticed))| {
            let mind = noticed.0.borrow_mut();
            (mind.next_look <= clock && link.is_enabled()).then(|| Looker {
                instance,
                owner: link.entity(),
                senses,
                mind,
            })
        })
        .collect();
    if due.is_empty() {
        return Vec::new();
    }
    due.sort_unstable_by(|a, b| a.mind.next_look.total_cmp(&b.mind.next_look));
    let navigation = navigation::of(world);
    let navigation = navigation.as_ref().map(|navigation| navigation.read());
    let (others, there) = others(world);
    let places: Vec<(DVec2, ())> = (noises.iter())
        .map(|made| (flat(made.noise.at), ()))
        .collect();
    let scene = Scene {
        world,
        clock,
        others,
        there,
        noises,
        heard: Squares::new(&places),
        physics: physics_api::world::of(world),
        ground: navigation.as_ref().and_then(|now| now.screens()),
    };
    let started = Instant::now();
    let mut events = Vec::new();
    for batch in due.chunks_mut(BATCH) {
        let chunks = batch.par_chunks_mut(TOGETHER);
        let done: Vec<Vec<Event>> = chunks
            .map(|lookers| {
                let mut events = Vec::new();
                for looker in lookers {
                    looker.look(&scene, &mut events);
                }
                events
            })
            .collect();
        events.extend(done.into_iter().flatten());
        if started.elapsed() > BUDGET {
            break;
        }
    }
    events
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}

/// Everyone who can be seen, and where.
fn others(world: &World) -> (Vec<Other>, Squares<(Team, f64), 8>) {
    profiling::profile_scope!("NPCs::WhoIsThere");
    let found: Vec<_> = world
        .query::<(&NoticeableComponent, &ComponentOwner)>()
        .filter(|(_, (noticeable, link))| noticeable.visible && link.is_enabled())
        .collect();
    let found = found.into_par_iter().with_min_len(BATCH);
    let (others, places): (Vec<Other>, Vec<_>) = found
        .map(|(_, (noticeable, link))| {
            let object = link.entity();
            // Nobody is near who is nowhere.
            let at = place(world, object).unwrap_or(DVec3::NAN);
            let up = |metres: f32| at + DVec3::Y * f64::from(metres);
            let other = Other {
                object,
                at,
                eyes: up(noticeable.eye_height),
                body: up(noticeable.body_height),
            };
            let what = (team(&noticeable.team), other.body.y);
            (other, (flat(at), what))
        })
        .unzip();
    let there = Squares::new(&places);
    (others, there)
}

impl Looker<'_> {
    fn look(&mut self, scene: &Scene, events: &mut Vec<Event>) {
        self.mind.next_look = scene.clock + LOOK_EVERY;
        let Some(matrix) = world_matrix_of(scene.world, self.owner) else {
            return;
        };
        let here = matrix.w_axis.truncate();
        let me = noticeable(scene.world, self.owner);
        let eyes = here + DVec3::Y * f64::from(me.map_or(1.6, |me| me.eye_height));
        let team = me.map_or(0, |me| team(&me.team));
        let before: Vec<Entity> = self.mind.seen.iter().map(|known| known.who).collect();

        let facing = -matrix.z_axis.truncate();
        self.see(scene, eyes, facing, team);
        if let Some(noise) = self.hear(scene, here, eyes, team) {
            self.mind.heard = Some((noise.at, noise.by, scene.clock));
            events.push((self.instance, HEARD, noise.by.unwrap_or(self.owner)));
        }
        self.mind.listened = scene.clock;

        // What is gone from the level is not remembered either.
        let since = scene.clock - f64::from(self.senses.forgets_after);
        let is_known = |known: &Known| known.when >= since && scene.world.is_alive(known.who);
        let mind = &mut *self.mind;
        mind.seen.retain(is_known);
        mind.attacker = mind.attacker.filter(is_known);
        mind.heard = mind.heard.filter(|&(.., when)| when >= since);
        let now = || mind.seen.iter().map(|known| known.who);
        let new = now().filter(|who| !before.contains(who));
        events.extend(new.map(|who| (self.instance, SENSED, who)));
        let lost = before.iter().filter(|&&who| now().all(|now| now != who));
        events.extend(lost.map(|&who| (self.instance, LOST, who)));
    }

    /// Look at the enemies before it.
    fn see(&mut self, scene: &Scene, eyes: DVec3, facing: DVec3, team: Team) {
        let (senses, owner) = (self.senses, self.owner);
        let sight = f64::from(senses.sight);
        let always = f64::from(senses.always_within).powi(2);
        // Seen from above: a guard sees what stands on a box before it.
        let from = flat(eyes);
        let facing = flat(facing).normalize_or_zero();
        let edge = (f64::from(senses.angle.min(360.0)) * 0.5)
            .to_radians()
            .cos();
        let mut found: Vec<(f64, &Other)> = Vec::new();
        scene.there.near(from, sight, |held, aside| {
            let (other, height) = held.what;
            let away = aside + (height - eyes.y).powi(2);
            if is_enemy(team, other)
                && away <= sight * sight
                && (away <= always || facing.dot(held.at - from) >= edge * aside.sqrt())
            {
                found.push((away, &scene.others[held.who as usize]));
            }
            f64::INFINITY
        });
        for count in [MINDED, NEAREST] {
            if found.len() > count {
                found.select_nth_unstable_by(count, |a, b| a.0.total_cmp(&b.0));
            }
            found.truncate(MINDED);
        }
        let mind = &mut *self.mind;
        for known in &mut mind.seen {
            // Whoever is not looked at now is as they were.
            known.plain &= found.iter().any(|(_, other)| other.object == known.who);
        }
        let few = found.len().min(NEAREST);
        let (nearest, others) = found.split_at_mut(few);
        others.sort_unstable_by_key(|(_, other)| other.object.bits());
        let turn = mind.turn as usize;
        mind.turn = mind.turn.wrapping_add(NEAREST as u32);
        let others = (0..others.len().min(NEAREST)).map(|n| &others[(turn + n) % others.len()]);
        for (_, other) in nearest.iter().chain(others) {
            let ignore = [owner, other.object];
            let sees = [other.body, other.eyes]
                .into_iter()
                .any(|to| scene.is_clear(eyes, to, &ignore));
            mind.saw(other, sees, eyes, scene.clock);
        }
    }

    /// The loudest noise it hears of those made since it last listened.
    fn hear(&self, scene: &Scene, here: DVec3, ears: DVec3, team: Team) -> Option<Noise> {
        if scene.noises.is_empty() {
            return None;
        }
        let hearing = f64::from(self.senses.hearing);
        // How much of the way it carries it has come, and which it is.
        let mut loudest = [(f64::INFINITY, 0); LISTENED];
        scene.heard.near(flat(here), hearing, |held, _| {
            let made = &scene.noises[held.who as usize];
            let away = made.noise.at.distance(here);
            let part = away / f64::from(made.noise.reach);
            let is_friend = made.noise.by == Some(self.owner) || (team != 0 && made.team == team);
            if away <= hearing && part <= 1.0 && !is_friend && made.when >= self.mind.listened {
                let place = loudest.partition_point(|&(other, _)| other <= part);
                if place < LISTENED {
                    loudest[place..].rotate_right(1);
                    loudest[place] = (part, held.who as usize);
                }
            }
            f64::INFINITY
        });
        loudest
            .into_iter()
            .take_while(|&(part, _)| part <= 1.0)
            .map(|(part, which)| (part, scene.noises[which].noise))
            .find(|&(part, noise)| {
                let ignore = [self.owner, noise.by.unwrap_or(self.owner)];
                // Not from in the ground, when it is made at someone's feet.
                let from = noise.at + DVec3::Y * 0.5;
                part * MUFFLED <= 1.0 || scene.is_clear(ears, from, &ignore)
            })
            .map(|(_, noise)| noise)
    }
}

impl Mind {
    fn saw(&mut self, other: &Other, sees: bool, eyes: DVec3, clock: f64) {
        let known = self.seen.iter().position(|known| known.who == other.object);
        let now = Known {
            who: other.object,
            at: other.at,
            when: clock,
            plain: true,
        };
        match known {
            Some(known) if sees => self.seen[known] = now,
            Some(known) => self.seen[known].plain = false,
            None if !sees => {}
            None if self.seen.len() < KNOWN => self.seen.push(now),
            None => {
                // The furthest makes room for one who is nearer.
                let away = |known: &Known| known.at.distance_squared(eyes);
                let furthest = (self.seen.iter_mut()).max_by(|a, b| away(a).total_cmp(&away(b)));
                if let Some(furthest) = furthest.filter(|known| away(known) > away(&now)) {
                    *furthest = now;
                }
            }
        }
    }
}

impl Scene<'_> {
    /// Whether nothing solid is between.
    fn is_clear(&self, from: DVec3, to: DVec3, ignore: &[Entity]) -> bool {
        is_clear(self.ground, self.physics, from, to, ignore)
    }
}

/// Whether nothing solid is between two points, but for `ignore`.
pub(crate) fn is_clear(
    ground: Option<&Screens>,
    physics: Option<&dyn Physics>,
    from: DVec3,
    to: DVec3,
    ignore: &[Entity],
) -> bool {
    if ground.is_some_and(|ground| ground.hides(from, to)) {
        return false;
    }
    let Some(physics) = physics else {
        return true;
    };
    let filter = Filter {
        ignore,
        ..Filter::default()
    };
    let way = (to - from).as_vec3();
    let hit = physics.raycast(&Ray::new(from, way, way.length()), &filter);
    hit.is_none()
}
