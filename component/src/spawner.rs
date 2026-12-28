//! NPCs made as the game goes: so many kept alive, one after another or in
//! waves, and taken away when no player is near.
//!
//! The NPC they are copies of is an object of the level. It sleeps while a
//! spawner names it: its components are off, so it neither shows nor acts.
//! One that is destroyed is gone; its spawner makes another after a while.

use engine_class_derive::{engine_class, world_component};
use glam::DVec3;
use pulsar_class::replication::has_authority;
use pulsar_scene_model::Name;
use pulsar_scene_model::attachments;
use pulsar_scene_model::piloted::Piloted;
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scenedb::{Entity, World};

use crate::agent::NavAgentComponent;
use crate::navigation;
use crate::senses::{self, NoticeableComponent, PLAYER_TEAM};
use crate::{group, spots};

pub const SPAWNER_CLASS_NAME: &str = "SpawnerComponent";

/// NPCs made in one frame, by all spawners together.
const PER_FRAME: u32 = 8;

/// Keeps NPCs like one of the level's alive around its object.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct SpawnerComponent {
    #[property]
    pub active: bool,
    /// The NPC to copy: an object's id or name.
    #[property]
    pub template: String,
    /// How many it keeps alive.
    #[property(min = 1.0, max = 1000.0, step = 1.0)]
    pub alive: u32,
    /// How many it makes at a time.
    #[property(min = 1.0, max = 1000.0, step = 1.0)]
    pub at_once: u32,
    /// Seconds before the next are made.
    #[property(min = 0.0, max = 3600.0, step = 0.5)]
    pub delay: f32,
    /// Waves: all `alive` of them at once, and the next only when none is left.
    #[property]
    pub in_waves: bool,
    /// How many it makes in all. 0 is no end.
    #[property(min = 0.0, max = 100000.0, step = 1.0)]
    pub total: u32,
    /// How far from its object they appear, metres.
    #[property(min = 1.0, max = 10000.0, step = 1.0)]
    pub radius: f32,
    /// One further than this from every player is taken away, and none are
    /// made while the spawner is. 0: they stay.
    #[property(min = 0.0, max = 100000.0, step = 1.0)]
    pub remove_beyond: f32,
    /// How many it has made.
    pub made: u32,
    /// The ids of those alive.
    pub out: Vec<String>,
    /// Seconds until it makes more.
    pub wait: f32,
    /// How many of those it makes at once are still to be made: a frame has
    /// room for a few.
    pub pending: u32,
    /// The classes of the template's components that were off already.
    pub off: Vec<String>,
}

impl Default for SpawnerComponent {
    fn default() -> Self {
        Self {
            active: true,
            template: String::new(),
            alive: 3,
            at_once: 1,
            delay: 5.0,
            in_waves: false,
            total: 0,
            radius: 5.0,
            remove_beyond: 0.0,
            made: 0,
            out: Vec::new(),
            wait: 0.0,
            pending: 0,
            off: Vec::new(),
        }
    }
}

#[world_component]
impl SpawnerComponent {}

#[pulsar_scenedb::component_methods]
impl SpawnerComponent {
    /// Start or stop making NPCs. Those alive stay.
    #[world_method(category = "NPCs|Spawner")]
    fn set_active(world: &mut World, entity: Entity, active: bool) -> Result<(), String> {
        let mut spawner = world
            .get_mut::<SpawnerComponent>(entity)
            .ok_or("it is not a spawner")?;
        spawner.active = active;
        Ok(())
    }

    /// How many of those it made are alive.
    #[world_method(category = "NPCs|Spawner")]
    fn count_alive(world: &World, entity: Entity) -> Result<i64, String> {
        let spawner = world
            .get::<SpawnerComponent>(entity)
            .ok_or("it is not a spawner")?;
        let there = spawner
            .out
            .iter()
            .filter(|id| world.entity_for(id).is_some());
        Ok(there.count() as i64)
    }
}

impl SpawnerComponent {
    /// How many to make now, with `alive` of them there and `seconds` passed.
    /// Who makes them takes them off [`Self::pending`].
    fn due(&mut self, alive: u32, seconds: f32) -> u32 {
        let missing = self.alive.max(1).saturating_sub(alive);
        let left = match self.total {
            0 => u32::MAX,
            total => total.saturating_sub(self.made),
        };
        if !self.active || missing == 0 || left == 0 {
            (self.pending, self.wait) = (0, self.delay);
            return 0;
        }
        if self.pending == 0 {
            if self.in_waves && alive > 0 {
                // The delay begins when the last of the wave is gone.
                self.wait = self.delay;
                return 0;
            }
            self.wait -= seconds;
            if self.wait > 0.0 {
                return 0;
            }
            self.wait = self.delay;
            let at_once = if self.in_waves {
                missing
            } else {
                self.at_once.max(1)
            };
            self.pending = at_once.min(missing).min(left);
        }
        self.pending.min(missing).min(left)
    }
}

/// The object with this id or name.
pub(crate) fn find_object(world: &World, template: &str) -> Option<Entity> {
    let template = template.trim();
    if template.is_empty() {
        return None;
    }
    world.entity_for(template).or_else(|| {
        let mut named = world.query::<&Name>();
        named.find(|(_, name)| name.0 == template).map(|(e, _)| e)
    })
}

/// `object` and all that is in it.
fn tree(world: &World, object: Entity) -> Vec<Entity> {
    let mut all = world.descendants_of(Some(object));
    all.push(object);
    all
}

/// Turn all of the template off, noting what was off before.
fn put_to_sleep(world: &mut World, spawner: Entity, template: Entity) {
    let instances: Vec<Entity> = tree(world, template)
        .into_iter()
        .flat_map(|object| attachments::instances(world, object))
        .collect();
    if !instances.iter().any(|&i| attachments::is_enabled(world, i)) {
        return;
    }
    let off: Vec<String> = instances
        .iter()
        .filter(|&&i| !attachments::is_enabled(world, i))
        .filter_map(|&i| Some(attachments::meta(world, i)?.class_name.clone()))
        .collect();
    if let Some(mut spawner) = world.get_mut::<SpawnerComponent>(spawner) {
        spawner.off = off;
    }
    for instance in instances {
        attachments::set_enabled(world, instance, false);
    }
}

fn wake(world: &mut World, copy: Entity, off: &[String]) {
    for object in tree(world, copy) {
        for instance in attachments::instances(world, object) {
            let stays_off = attachments::meta(world, instance)
                .is_some_and(|meta| off.contains(&meta.class_name));
            attachments::set_enabled(world, instance, !stays_off);
        }
    }
}

/// Where the players are.
fn players(world: &World) -> Vec<DVec3> {
    let noticed = attachments::enabled_components::<NoticeableComponent>(world)
        .filter(|(_, _, one)| one.team.trim() == PLAYER_TEAM)
        .map(|(_, object, _)| object);
    let piloted = world.query::<&Piloted>().map(|(object, _)| object);
    noticed
        .chain(piloted)
        .filter_map(|object| senses::place(world, object))
        .collect()
}

/// Whether `at` is further than `beyond` from all of `players`, of which there
/// is at least one.
fn is_far(players: &[DVec3], at: DVec3, beyond: f32) -> bool {
    let beyond = f64::from(beyond);
    beyond > 0.0 && !players.is_empty() && players.iter().all(|p| p.distance(at) > beyond)
}

/// Make and take away what the level's spawners should. Call it once a frame.
pub fn run(world: &mut World, seconds: f32) {
    let spawners: Vec<(Entity, Entity, SpawnerComponent)> =
        attachments::enabled_components::<SpawnerComponent>(world)
            .map(|(instance, object, spawner)| (instance, object, spawner.clone()))
            .collect();
    if spawners.is_empty() {
        return;
    }
    // Every machine has the template, and it sleeps on all of them.
    for (instance, _, spawner) in &spawners {
        if let Some(template) = find_object(world, &spawner.template) {
            put_to_sleep(world, *instance, template);
        }
    }
    if !has_authority(world) {
        return;
    }
    if navigation::of(world).is_some_and(|navigation| navigation.read().is_arriving()) {
        return;
    }
    profiling::profile_scope!("NPCs::Spawners");
    let players = players(world);
    // Who is gone and who is too far, for all spawners before any makes more:
    // the id of one that is gone may be given again.
    for (instance, _, spawner) in &spawners {
        let mut removed = 0;
        let mut out = Vec::new();
        for id in &spawner.out {
            let Some(npc) = world.entity_for(id) else {
                continue;
            };
            let at = senses::place(world, npc);
            if at.is_some_and(|at| is_far(&players, at, spawner.remove_beyond)) {
                world.despawn_tree(npc);
                removed += 1;
            } else {
                out.push(id.clone());
            }
        }
        if let Some(mut spawner) = world.get_mut::<SpawnerComponent>(*instance) {
            spawner.made = spawner.made.saturating_sub(removed);
            spawner.out = out;
        }
    }
    let mut left = PER_FRAME;
    for (instance, object, _) in spawners {
        let Some(mut state) = world.get::<SpawnerComponent>(instance).cloned() else {
            continue;
        };
        let Some(template) = find_object(world, &state.template) else {
            continue;
        };
        let at = senses::place(world, object);
        if left == 0 || at.is_none_or(|at| is_far(&players, at, state.remove_beyond)) {
            continue;
        }
        let count = state.due(state.out.len() as u32, seconds).min(left);
        let agent = (attachments::instances(world, template).into_iter())
            .find_map(|i| world.get::<NavAgentComponent>(i).cloned())
            .unwrap_or_default();
        let mut taken = Vec::new();
        for _ in 0..count {
            let mut seed = instance.bits() ^ u64::from(state.made);
            spots::random(&mut seed);
            let Some(at) = group::place(world, object, &agent, state.radius, &taken, &mut seed)
            else {
                break;
            };
            taken.push(at);
            match group::copy(world, template, at, &mut seed) {
                Ok(npc) => {
                    wake(world, npc, &state.off);
                    state.made += 1;
                    state.pending -= 1;
                    left -= 1;
                    if let Some(id) = world.stable_id_of(npc) {
                        state.out.push(id.to_owned());
                    }
                }
                Err(why) => {
                    tracing::warn!("a spawner could not make an NPC: {why}");
                    // It tries again after the delay.
                    state.pending = 0;
                    break;
                }
            }
        }
        if let Some(mut held) = world.get_mut::<SpawnerComponent>(instance) {
            (held.made, held.out, held.wait, held.pending) =
                (state.made, state.out, state.wait, state.pending);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(spawner: &mut SpawnerComponent, alive: u32, seconds: f32) -> u32 {
        made_of(spawner, alive, seconds, u32::MAX)
    }

    /// As [`made`], in a frame with room for `room`.
    fn made_of(spawner: &mut SpawnerComponent, alive: u32, seconds: f32, room: u32) -> u32 {
        let count = spawner.due(alive, seconds).min(room);
        spawner.made += count;
        spawner.pending -= count;
        count
    }

    #[test]
    fn it_keeps_so_many_alive_with_a_delay_between() {
        let mut spawner = SpawnerComponent {
            alive: 2,
            delay: 5.0,
            total: 3,
            ..SpawnerComponent::default()
        };
        assert_eq!(made(&mut spawner, 0, 0.1), 1, "the first at once");
        assert_eq!(made(&mut spawner, 1, 1.0), 0);
        assert_eq!(made(&mut spawner, 1, 4.5), 1);
        assert_eq!(made(&mut spawner, 2, 60.0), 0);
        assert_eq!(
            made(&mut spawner, 1, 1.0),
            0,
            "the delay runs from the loss"
        );
        assert_eq!(made(&mut spawner, 1, 4.5), 1);
        assert_eq!(made(&mut spawner, 0, 60.0), 0, "all three are made");
    }

    #[test]
    fn a_wave_comes_when_the_last_is_gone() {
        let mut spawner = SpawnerComponent {
            alive: 3,
            delay: 2.0,
            in_waves: true,
            ..SpawnerComponent::default()
        };
        assert_eq!(made(&mut spawner, 0, 0.1), 3);
        assert_eq!(made(&mut spawner, 3, 0.1), 0);
        assert_eq!(made(&mut spawner, 1, 9.0), 0, "one is still there");
        assert_eq!(made(&mut spawner, 0, 1.0), 0);
        assert_eq!(made(&mut spawner, 0, 1.5), 3);
    }

    #[test]
    fn more_than_a_frame_has_room_for_come_in_the_next_ones() {
        for in_waves in [false, true] {
            let mut spawner = SpawnerComponent {
                alive: 20,
                at_once: 20,
                in_waves,
                ..SpawnerComponent::default()
            };
            assert_eq!(made_of(&mut spawner, 0, 0.1, 8), 8);
            assert_eq!(made_of(&mut spawner, 8, 0.1, 8), 8);
            assert_eq!(made_of(&mut spawner, 16, 0.1, 8), 4);
            // Lost before the spawner saw all of them there.
            assert_eq!(made_of(&mut spawner, 1, 0.1, 8), 0, "waves: {in_waves}");
        }
    }

    #[test]
    fn far_is_far_from_every_player() {
        let players = [DVec3::ZERO, DVec3::X * 100.0];
        assert!(!is_far(&players, DVec3::X * 90.0, 20.0));
        assert!(is_far(&players, DVec3::X * 50.0, 20.0));
        assert!(!is_far(&players, DVec3::X * 50.0, 0.0));
        assert!(!is_far(&[], DVec3::X * 50.0, 20.0));
    }
}
