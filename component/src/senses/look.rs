//! Everyone's senses, on every core.
//!
//! An NPC looks and listens a few times a second, each in its turn, and a
//! frame spends only so long on it: when there are more than it has time for,
//! those who waited longest go first and nobody is left out.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use audio_api::{Cause, Noises};
use glam::{DVec2, DVec3};
use npcs_nav::sight::Screens;
use npcs_nav::squares::Squares;
use parking_lot::Mutex;
use physics_api::world::{Filter, Physics, Ray};
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments::{self, ComponentOwner};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::queue_component_event;
use rayon::prelude::*;

use super::player::{self, PLAYER_TEAM, Players};
use super::{
    HEARD, Known, LOST, Mind, NoticeableComponent, Noticed, SENSED, SensesComponent, place,
};
use crate::agent;
use crate::attitudes::{Attitude, Attitudes};
use crate::budget::Part;
use crate::navigation;
use crate::planets::Ups;

/// Seconds between two looks of one NPC.
const LOOK_EVERY: f64 = 0.15;
/// Lookers between two looks at the clock, and those one core takes at once.
const BATCH: usize = 256;
const TOGETHER: usize = 32;
/// An NPC minds the nearest of the enemies before it: these few at every
/// look, and as many of the others in turns.
const MINDED: usize = 24;
const NEAREST: usize = 4;
/// Teams that are kept apart, so that nobody looks through their own; those of
/// further teams are kept together.
const SIDES: usize = 16;
/// Those it remembers.
const KNOWN: usize = 32;
/// Noises that are kept, and for how many seconds: until all have listened.
const NOISES: usize = 1024;
const RINGS: f64 = 1.0;
/// A noise carries so many times less far through something solid, where
/// nobody finds out how it spreads.
const MUFFLED: f64 = 2.0;
/// Noises that are found out about at once. In a din of more, the others go
/// straight.
const ASKED: usize = 64;
/// Seconds that finding out how a noise spreads may take.
const PATIENCE: f64 = 0.5;
/// The loudest noises it tells apart when it listens.
const LISTENED: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct Noise {
    pub at: DVec3,
    /// How far it carries, metres.
    pub reach: f32,
    pub by: Option<Entity>,
}

struct Made {
    noise: Noise,
    /// Since when it can be heard.
    when: f64,
    /// The team of who made it.
    team: Team,
    spread: Spread,
    /// Someone was near enough to hear it while it was [`Spread::New`].
    wanted: AtomicBool,
}

/// What is known of the ways a noise takes. The audio plugin finds them, for
/// those that someone is near enough to hear.
enum Spread {
    /// Nobody was near enough yet.
    New,
    Asked {
        since: f64,
        noise: Arc<audio_api::Noise>,
    },
    Found(Arc<audio_api::Noise>),
    /// Nobody finds them out: it goes straight, and what is solid muffles it.
    Straight,
}

/// What a level's senses share, on the first thing that has any.
#[derive(Default)]
struct Shared {
    /// Seconds of the game, by which everything here is dated.
    clock: f64,
    noises: VecDeque<Made>,
    players: Players,
    /// Where the players and their friends are.
    watching: Vec<DVec3>,
    /// Between a [`look`] and the [`notice`] after it.
    found: Mutex<Option<Found>>,
}

/// A team's name as a number; 0 without one.
type Team = u64;

pub(crate) fn team(name: &str) -> Team {
    let name = name.trim();
    if name.is_empty() {
        return 0;
    }
    let mut hash = crate::solids::Hash::default();
    hash.write(name.as_bytes());
    hash.finish().max(1)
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
    world.insert(home, Noises::default());
    Some(home)
}

pub(super) fn clock(world: &World) -> f64 {
    let shared = world.query::<&Shared>().next();
    shared.map_or(0.0, |(_, shared)| shared.clock)
}

/// Where the players and their friends are, as far as NPCs know.
pub(crate) fn players(world: &World) -> Vec<DVec3> {
    let shared = world.query::<&Shared>().next();
    shared.map_or_else(Vec::new, |(_, shared)| shared.watching.clone())
}

/// Let those who are near enough hear it.
pub fn noise(world: &mut World, noise: Noise) {
    let by = noise.by.and_then(|by| noticeable(world, by));
    let team = by.map_or(0, |by| team(&by.team));
    let home = shared(world);
    let noises = home.and_then(|home| world.get::<Noises>(home));
    let spread = match noises.is_some_and(Noises::is_answered) {
        true => Spread::New,
        false => Spread::Straight,
    };
    if let Some(mut shared) = home.and_then(|home| world.get_mut::<Shared>(home)) {
        let when = shared.clock;
        if shared.noises.len() == NOISES {
            shared.noises.pop_front();
        }
        shared.noises.push_back(Made {
            noise,
            when,
            team,
            spread,
            wanted: AtomicBool::new(false),
        });
    }
}

/// Let the noises be heard that the level's sounds made: a character's steps,
/// what falls, an alarm.
///
/// Whoever is on no team is nobody's enemy, and nobody minds their steps or
/// what they run into: a crowd of them would go and look for each other.
fn take_made(world: &mut World, home: Entity) {
    if !world.get::<Noises>(home).is_some_and(Noises::is_made) {
        return;
    }
    let made = world.get_mut::<Noises>(home);
    let made = made.map_or_else(VecDeque::new, |mut noises| noises.take_made());
    for made in made {
        let other = match made.cause {
            Cause::Hit(other) => Some(other),
            Cause::Step | Cause::Sound => None,
        };
        let teams = [Some(made.by), other].into_iter().flatten();
        let teams = teams.filter_map(|who| Some((who, team(&noticeable(world, who)?.team))));
        // What a character runs into is heard as theirs.
        let who = teams.max_by_key(|&(_, team)| team != 0);
        let by = match (made.cause, who) {
            (Cause::Step, None) | (Cause::Step | Cause::Hit(_), Some((_, 0))) => continue,
            (_, who) => who.map_or(made.by, |(who, _)| who),
        };
        let (at, reach) = (made.at, made.reach);
        noise(
            world,
            Noise {
                at,
                reach,
                by: Some(by),
            },
        );
    }
}

/// Keep the noises that ring, and let those be heard that it is known of by now
/// how they spread. The last look was at `clock`.
fn ring(noises: &mut VecDeque<Made>, clock: f64) {
    noises.retain_mut(|made| {
        let known = match &made.spread {
            Spread::Asked { noise, .. } if noise.ways().is_some() => {
                Spread::Found(Arc::clone(noise))
            }
            Spread::Asked { since, .. } if clock - since > PATIENCE => Spread::Straight,
            Spread::Asked { .. } => return true,
            _ => return clock - made.when <= RINGS,
        };
        made.spread = known;
        // Nobody has listened to it since.
        made.when = clock;
        true
    });
}

/// Have it found how the noises spread that someone may hear, as of a look at
/// `clock`.
fn ask(noises: &mut VecDeque<Made>, asked: &mut Noises, clock: f64) {
    let is_asked = |made: &&Made| matches!(made.spread, Spread::Asked { .. });
    let mut left = ASKED.saturating_sub(noises.iter().filter(is_asked).count());
    for made in noises {
        if !std::mem::take(made.wanted.get_mut()) {
            continue;
        }
        if left == 0 {
            made.spread = Spread::Straight;
            made.when = clock;
            continue;
        }
        left -= 1;
        made.spread = Spread::Asked {
            since: clock,
            noise: asked.ask(made.noise.at, made.noise.reach),
        };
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

/// Those of one team, or of all teams without one of their own.
struct Side {
    team: Option<Team>,
    /// The number of the first in [`Scene::others`].
    first: usize,
    /// Their teams and how high their bodies are, by where they are.
    there: Squares<(Team, f64), 8>,
}

/// What everyone looks at.
struct Scene<'w> {
    world: &'w World,
    clock: f64,
    others: Vec<Other>,
    sides: Vec<Side>,
    noises: &'w VecDeque<Made>,
    /// Where they are, and where they come out of a portal.
    heard: Squares<Source, 8>,
    physics: Option<&'w dyn Physics>,
    ground: Option<&'w Screens>,
    ups: Ups,
    attitudes: Attitudes,
}

/// A place that a noise comes from.
#[derive(Clone, Copy, Default)]
struct Source {
    /// Its number in [`Scene::noises`].
    noise: u32,
    at: DVec3,
    /// Metres it came before.
    before: f64,
}

struct Looker<'w> {
    instance: Entity,
    owner: Entity,
    senses: &'w SensesComponent,
    next_look: f64,
    noticed: &'w Noticed,
}

/// Someone who looks, and what it knows by it.
struct Looking<'w> {
    instance: Entity,
    owner: Entity,
    senses: &'w SensesComponent,
    mind: Mind,
}

/// On whom, what, and who it is about.
type Event = (Entity, &'static str, Entity);

/// What one of them saw and heard, on its senses.
struct Look {
    instance: Entity,
    /// Its mind's revision when it looked.
    before: u32,
    mind: Mind,
    events: Vec<Event>,
}

/// What a frame's looks found, until it is noticed.
struct Found {
    clock: f64,
    looks: Vec<Look>,
    /// Where the players and their friends are, when anyone looked.
    watching: Option<Vec<DVec3>>,
}

/// Look and listen, by reading alone, so that others may read the level
/// meanwhile. [`notice`] makes it known. Call it once a frame.
pub fn look(world: &World, seconds: f32) {
    let Some((_, shared)) = world.query::<&Shared>().next() else {
        return;
    };
    profiling::profile_scope!("NPCs::Senses");
    let clock = shared.clock + f64::from(seconds);
    let (looks, watching) = everyone(world, clock, &shared.noises, &shared.players.objects);
    *shared.found.lock() = Some(Found {
        clock,
        looks,
        watching,
    });
}

/// Know what the last [`look`] found, and make ready for the next. Call it
/// before NPCs decide.
pub fn notice(world: &mut World) {
    let Some(home) = shared(world) else {
        return;
    };
    profiling::profile_scope!("NPCs::Notice");
    let shared = world.get_mut::<Shared>(home);
    let Some((found, mut players, mut noises, mut clock)) = shared.map(|mut shared| {
        let shared = &mut *shared;
        let players = std::mem::take(&mut shared.players);
        let noises = std::mem::take(&mut shared.noises);
        (shared.found.get_mut().take(), players, noises, shared.clock)
    }) else {
        return;
    };
    let mut watching = None;
    if let Some(found) = found {
        (clock, watching) = (found.clock, found.watching);
        if let Some(mut asked) = world.get_mut::<Noises>(home) {
            ask(&mut noises, &mut asked, clock);
        }
        for look in found.looks {
            know(world, look);
        }
    }
    for object in players.new_ones(world) {
        player::make_noticeable(world, object);
    }
    ring(&mut noises, clock);
    if let Some(mut shared) = world.get_mut::<Shared>(home) {
        (shared.clock, shared.players, shared.noises) = (clock, players, noises);
        if let Some(watching) = watching {
            shared.watching = watching;
        }
    }
    take_made(world, home);
    if world.query::<&SensesComponent>().count()
        == world.query::<(&SensesComponent, &Noticed)>().count()
    {
        return;
    }
    let all = world.query::<&SensesComponent>();
    let all = all.map(|(instance, _)| instance);
    let fresh = all.filter(|&instance| world.get::<Noticed>(instance).is_none());
    let fresh: Vec<Entity> = fresh.collect();
    for (index, instance) in fresh.into_iter().enumerate() {
        // Spread over the frames, so that a crowd does not look all at once.
        let wait = (index % 16) as f64 / 16.0 * LOOK_EVERY;
        world.insert(instance, Noticed::new(clock + wait, clock));
    }
}

/// Have the one who took this `look` know what it found.
fn know(world: &mut World, look: Look) {
    let Some(noticed) = world.get::<Noticed>(look.instance) else {
        return;
    };
    let mut mind = noticed.0.borrow_mut();
    // It was made to forget meanwhile, and what it was looking at too.
    if mind.forgot != look.mind.forgot {
        return;
    }
    // Or it was hurt meanwhile.
    let hurt = (mind.revision != look.before).then_some(mind.attacker);
    let revision = mind.revision.wrapping_add(1);
    *mind = look.mind;
    mind.revision = revision;
    mind.attacker = hurt.unwrap_or(mind.attacker);
    drop(mind);
    for (on, name, who) in look.events {
        queue_component_event(world, on, name, vec![DynValue::U64(who.bits())]);
    }
}

/// The looks of a frame; and where the players and their friends are, when
/// anyone looked.
fn everyone(
    world: &World,
    clock: f64,
    noises: &VecDeque<Made>,
    players: &[Entity],
) -> (Vec<Look>, Option<Vec<DVec3>>) {
    let mut due: Vec<Looker> = world
        .query::<(&SensesComponent, &ComponentOwner, &Noticed)>()
        .filter_map(|(instance, (senses, link, noticed))| {
            let next_look = noticed.0.borrow().next_look;
            let looks = next_look <= clock && link.is_enabled();
            (looks && agent::is_own(world, link.entity())).then(|| Looker {
                instance,
                owner: link.entity(),
                senses,
                next_look,
                noticed,
            })
        })
        .collect();
    if due.is_empty() {
        return (Vec::new(), None);
    }
    due.sort_unstable_by(|a, b| a.next_look.total_cmp(&b.next_look));
    let navigation = navigation::of(world);
    let navigation = navigation.as_ref().map(|navigation| navigation.read());
    let ups = Ups::of(world);
    let (others, sides) = others(world, &ups);
    let friends = sides
        .iter()
        .find(|side| side.team == Some(team(PLAYER_TEAM)));
    let friends = friends.map_or(&[][..], |side| &others[side.first..][..side.there.len()]);
    let mut watching: Vec<DVec3> = friends.iter().map(|other| other.at).collect();
    watching.extend(players.iter().filter_map(|&player| place(world, player)));
    let places: Vec<(DVec2, Source)> = (sources(world, noises).into_iter())
        .map(|source| (flat(source.at), source))
        .collect();
    let scene = Scene {
        world,
        clock,
        others,
        sides,
        noises,
        heard: Squares::new(&places),
        physics: physics_api::world::of(world),
        ground: navigation.as_ref().and_then(|now| now.screens()),
        ups,
        attitudes: Attitudes::of(world),
    };
    let (started, time) = (Instant::now(), Part::Looking.time());
    let mut looks = Vec::with_capacity(due.len());
    for batch in due.chunks(BATCH) {
        let batch = batch.par_iter().with_min_len(TOGETHER);
        looks.par_extend(batch.map(|looker| looker.look(&scene)));
        if started.elapsed() > time {
            break;
        }
    }
    (looks, Some(watching))
}

/// Where the noises come from, those that come out of a portal too.
fn sources(world: &World, noises: &VecDeque<Made>) -> Vec<Source> {
    if noises.is_empty() {
        return Vec::new();
    }
    let passages = pulsar_solids::passages(world);
    let mut sources = Vec::with_capacity(noises.len());
    for (noise, made) in noises.iter().enumerate() {
        let source = Source {
            noise: noise as u32,
            at: made.noise.at,
            before: 0.0,
        };
        sources.push(source);
        if matches!(made.spread, Spread::Straight) {
            continue;
        }
        // Whoever would see it through the entry hears it there.
        sources.extend(passages.iter().filter_map(|passage| {
            let before = passage.exit.centre.distance(source.at);
            (before < f64::from(made.noise.reach)).then_some(Source {
                at: passage.entry.centre,
                before,
                ..source
            })
        }));
    }
    sources
}

fn flat(at: DVec3) -> DVec2 {
    DVec2::new(at.x, at.z)
}

/// Everyone who can be an enemy, team by team.
fn others(world: &World, ups: &Ups) -> (Vec<Other>, Vec<Side>) {
    profiling::profile_scope!("NPCs::WhoIsThere");
    let mut sizes: Vec<(Team, usize)> = Vec::new();
    let mut found = Vec::new();
    for (_, (noticeable, link)) in world.query::<(&NoticeableComponent, &ComponentOwner)>() {
        let team = team(&noticeable.team);
        if !noticeable.visible || team == 0 || !link.is_enabled() {
            continue;
        }
        let known = sizes.iter().position(|&(known, _)| known == team);
        let side = known.unwrap_or_else(|| {
            if sizes.len() <= SIDES {
                sizes.push((team, 0));
            }
            sizes.len() - 1
        });
        sizes[side].1 += 1;
        found.push((side, team, noticeable, link));
    }
    found.sort_by_key(|&(side, ..)| side);
    let found = found.into_par_iter().with_min_len(BATCH);
    let (others, places): (Vec<Other>, Vec<_>) = found
        .map(|(_, team, noticeable, link)| {
            let object = link.entity();
            // Nobody is near who is nowhere.
            let at = place(world, object).unwrap_or(DVec3::NAN);
            let up = ups.at(at);
            let up = |metres: f32| at + up * f64::from(metres);
            let other = Other {
                object,
                at,
                eyes: up(noticeable.eye_height),
                body: up(noticeable.body_height),
            };
            let what = (team, other.body.y);
            (other, (flat(at), what))
        })
        .unzip();
    let mut first = 0;
    let sides = sizes.into_iter().enumerate().map(|(side, (team, count))| {
        let from = first;
        first += count;
        Side {
            team: (side < SIDES).then_some(team),
            first: from,
            there: Squares::new(&places[from..from + count]),
        }
    });
    let sides = sides.collect();
    (others, sides)
}

impl Looker<'_> {
    fn look(&self, scene: &Scene) -> Look {
        let mind = self.noticed.0.borrow().clone();
        let (before, mut events) = (mind.revision, Vec::new());
        let mut looking = Looking {
            instance: self.instance,
            owner: self.owner,
            senses: self.senses,
            mind,
        };
        looking.look(scene, &mut events);
        Look {
            instance: self.instance,
            before,
            mind: looking.mind,
            events,
        }
    }
}

impl Looking<'_> {
    fn look(&mut self, scene: &Scene, events: &mut Vec<Event>) {
        self.mind.next_look = scene.clock + LOOK_EVERY;
        let Some(matrix) = world_matrix_of(scene.world, self.owner) else {
            return;
        };
        let here = matrix.w_axis.truncate();
        let me = noticeable(scene.world, self.owner);
        let up = scene.ups.at(here);
        let eyes = here + up * f64::from(me.map_or(1.6, |me| me.eye_height));
        let team = me.map_or(0, |me| team(&me.team));
        let before: Vec<Entity> = self.mind.seen.iter().map(|known| known.who).collect();

        let facing = -matrix.z_axis.truncate();
        self.see(scene, eyes, up, facing, team);
        if let Some(noise) = self.hear(scene, here, eyes, team) {
            self.mind.heard = Some((noise.at, noise.by, scene.clock));
            events.push((self.instance, HEARD, noise.by.unwrap_or(self.owner)));
        }
        self.mind.listened = scene.clock;

        // What is gone from the level is not remembered either.
        let since = scene.clock - f64::from(self.senses.forgets_after);
        let is_known = |known: &Known| known.when >= since && scene.world.is_alive(known.who);
        // Who is no longer an enemy is not minded either.
        let is_enemy = |known: &Known| {
            noticeable(scene.world, known.who).is_none_or(|their| {
                let their = self::team(&their.team);
                their == 0 || scene.attitudes.between(team, their) == Attitude::Hostile
            })
        };
        let mind = &mut self.mind;
        mind.seen.retain(|known| is_known(known) && is_enemy(known));
        mind.attacker = mind.attacker.filter(is_known);
        mind.heard = mind.heard.filter(|&(.., when)| when >= since);
        let now = || mind.seen.iter().map(|known| known.who);
        let new = now().filter(|who| !before.contains(who));
        events.extend(new.map(|who| (self.instance, SENSED, who)));
        let lost = before.iter().filter(|&&who| now().all(|now| now != who));
        events.extend(lost.map(|&who| (self.instance, LOST, who)));
    }

    /// Look at the enemies before it.
    fn see(&mut self, scene: &Scene, eyes: DVec3, up: DVec3, ahead: DVec3, team: Team) {
        let (senses, owner) = (self.senses, self.owner);
        let sight = f64::from(senses.sight);
        let always = f64::from(senses.always_within).powi(2);
        // Seen from above: a guard sees what stands on a box before it.
        let from = flat(eyes);
        let facing = flat(ahead).normalize_or_zero();
        let (is_level, ahead) = (up == DVec3::Y, ahead.reject_from_normalized(up));
        let ahead = ahead.normalize_or_zero();
        let edge = (f64::from(senses.angle.min(360.0)) * 0.5)
            .to_radians()
            .cos();
        let mut found: Vec<(f64, &Other)> = Vec::new();
        let hostile = |other| scene.attitudes.between(team, other) == Attitude::Hostile;
        // The sides past the sixteenth hold several teams, told apart one by one.
        let sides = scene
            .sides
            .iter()
            .filter(|side| side.team.is_none_or(hostile));
        for side in sides.take_while(|_| team != 0) {
            side.there.near(from, sight, |held, aside| {
                let (other, height) = held.what;
                let away = aside + (height - eyes.y).powi(2);
                let object = scene.others[side.first + held.who as usize].object;
                if object == owner || !hostile(other) || away > sight * sight {
                    return f64::INFINITY;
                }
                let is_before = || {
                    if is_level {
                        return facing.dot(held.at - from) >= edge * aside.sqrt();
                    }
                    let way = DVec3::new(held.at.x, height, held.at.y) - eyes;
                    let way = way.reject_from_normalized(up);
                    ahead.dot(way) >= edge * way.length()
                };
                if away <= always || is_before() {
                    found.push((away, &scene.others[side.first + held.who as usize]));
                }
                f64::INFINITY
            });
        }
        for count in [MINDED, NEAREST] {
            if found.len() > count {
                found.select_nth_unstable_by(count, |a, b| a.0.total_cmp(&b.0));
            }
            found.truncate(MINDED);
        }
        let mind = &mut self.mind;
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

    /// The loudest noise it hears of those made since it last listened, and
    /// where to look for it.
    fn hear(&self, scene: &Scene, here: DVec3, ears: DVec3, team: Team) -> Option<Noise> {
        if scene.noises.is_empty() {
            return None;
        }
        let hearing = f64::from(self.senses.hearing);
        // How much of the way it carries it has come at least, and which it is.
        const NONE: (f64, usize) = (f64::INFINITY, usize::MAX);
        let mut loudest = [NONE; LISTENED];
        scene.heard.near(flat(here), hearing, |held, _| {
            let source = held.what;
            let which = source.noise as usize;
            let made = &scene.noises[which];
            let away = source.before + source.at.distance(here);
            let part = away / f64::from(made.noise.reach);
            // What a friend or a neutral does is no matter to it.
            let is_friend = made.noise.by == Some(self.owner)
                || (team != 0
                    && made.team != 0
                    && scene.attitudes.between(team, made.team) != Attitude::Hostile);
            if away > hearing || part > 1.0 || is_friend || made.when < self.mind.listened {
                return f64::INFINITY;
            }
            match made.spread {
                Spread::New => made.wanted.store(true, Ordering::Relaxed),
                Spread::Asked { .. } => {}
                Spread::Found(_) | Spread::Straight => {
                    // It may come both ways.
                    let known = loudest.iter().position(|&(_, other)| other == which);
                    let last = known.unwrap_or(LISTENED - 1);
                    let place = loudest.partition_point(|&(other, _)| other <= part);
                    if place <= last {
                        loudest[place..=last].rotate_right(1);
                        loudest[place] = (part, which);
                    }
                }
            }
            f64::INFINITY
        });
        let mut best: Option<(f64, Noise)> = None;
        for (part, which) in loudest {
            // It is no louder than it would be with nothing in between.
            if part > best.map_or(1.0, |(best, _)| best) {
                break;
            }
            let Made { noise, spread, .. } = &scene.noises[which];
            let heard = match spread {
                Spread::Found(ways) => ways.ways().and_then(|ways| {
                    let heard = ways.to(ears);
                    let part = heard.metres / f64::from(noise.reach);
                    let at = heard.from;
                    (heard.way <= hearing && part <= 1.0).then_some((part, Noise { at, ..*noise }))
                }),
                _ => {
                    let ignore = [self.owner, noise.by.unwrap_or(self.owner)];
                    // Not from in the ground, when it is made at someone's feet.
                    let from = noise.at + scene.ups.at(noise.at) * 0.5;
                    let is_heard = part * MUFFLED <= 1.0 || scene.is_clear(ears, from, &ignore);
                    is_heard.then_some((part, *noise))
                }
            };
            best = [best, heard]
                .into_iter()
                .flatten()
                .min_by(|a, b| a.0.total_cmp(&b.0));
        }
        best.map(|(_, noise)| noise)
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
