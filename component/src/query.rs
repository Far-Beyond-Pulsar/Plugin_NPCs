//! Spot searches an author makes: points around an NPC are tried, scored by the
//! tests the author chose and weighed, and it walks to the best.
//!
//! The tests are the properties of a [`SpotSearchComponent`]. A weight of 0
//! leaves a test out. A score is from 0 to 1. With the object that has it
//! selected, the editor shows the points and their scores.

use engine_class_derive::{engine_class, world_component};
use glam::DVec3;
use physics_api::world as physics;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::agent::{Goal, NavAgentComponent};
use crate::attitudes::{Attitude, Attitudes};
use crate::navigation::{self, REACH};
use crate::planets::way_around;
use crate::senses::{self, NoticeableComponent};

pub const SPOT_SEARCH_CLASS_NAME: &str = "SpotSearchComponent";

/// A point this near, metres, is where the NPC is.
const HERE: f64 = 1.0;
/// A way is looked for to this many of the best.
const WAYS: usize = 6;
/// Metres above or below that count as much higher or lower.
const HIGH: f64 = 5.0;

/// A search for a good place, by what counts and how much.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct SpotSearchComponent {
    /// How far around the NPC it looks, metres.
    #[property(min = 2.0, max = 200.0, step = 1.0)]
    pub range: f32,
    /// How many places it tries.
    #[property(min = 4.0, max = 128.0, step = 4.0)]
    pub points: u32,
    /// A short walk.
    #[property(min = 0.0, max = 10.0, step = 0.5)]
    pub near: f32,
    /// Being `distance` metres from the target.
    #[property(min = 0.0, max = 10.0, step = 0.5)]
    pub at_distance: f32,
    #[property(min = 0.0, max = 200.0, step = 0.5)]
    pub distance: f32,
    /// Seeing the target; below 0, being hidden from it.
    #[property(min = -10.0, max = 10.0, step = 0.5)]
    pub sight: f32,
    /// Only places that do what `sight` asks.
    #[property]
    pub must: bool,
    /// Standing higher.
    #[property(min = -10.0, max = 10.0, step = 0.5)]
    pub height: f32,
    /// Being near a friend.
    #[property(min = 0.0, max = 10.0, step = 0.5)]
    pub ally: f32,
    /// A friend further than this, metres, counts for nothing.
    #[property(min = 1.0, max = 200.0, step = 0.5)]
    pub ally_within: f32,
    /// The editor shows the search as if this object, by id or name, were the
    /// target.
    #[property]
    pub preview_target: String,
}

impl Default for SpotSearchComponent {
    fn default() -> Self {
        Self {
            range: 15.0,
            points: 32,
            near: 1.0,
            at_distance: 0.0,
            distance: 10.0,
            sight: 0.0,
            must: false,
            height: 0.0,
            ally: 0.0,
            ally_within: 10.0,
            preview_target: String::new(),
        }
    }
}

#[world_component]
impl SpotSearchComponent {}

/// What is found out about a place.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// Metres from the NPC, straight.
    pub walk: f64,
    /// Metres from the target; nothing without one.
    pub target: Option<f64>,
    /// Whether the target is seen from there.
    pub seen: Option<bool>,
    /// Metres above the NPC.
    pub height: f64,
    /// Metres to the nearest friend.
    pub ally: Option<f64>,
}

impl SpotSearchComponent {
    /// From 0 to 1; nothing for a place that must not be.
    pub fn score(&self, facts: &Facts) -> Option<f64> {
        let (mut sum, mut all) = (0.0, 0.0);
        let mut test = |weight: f32, part: f64| {
            let weight = f64::from(weight.abs());
            sum += weight * part.clamp(0.0, 1.0);
            all += weight;
        };
        let range = f64::from(self.range).max(1.0);
        test(self.near, 1.0 - facts.walk / range);
        if let Some(target) = facts.target {
            let off = (target - f64::from(self.distance)).abs();
            test(self.at_distance, 1.0 - off / range);
        }
        if let Some(seen) = facts.seen.filter(|_| self.sight != 0.0) {
            let is_right = seen == (self.sight > 0.0);
            if self.must && !is_right {
                return None;
            }
            test(self.sight, f64::from(u8::from(is_right)));
        }
        let up = (facts.height / HIGH).clamp(-1.0, 1.0) * 0.5 + 0.5;
        let up = if self.height < 0.0 { 1.0 - up } else { up };
        test(self.height, up);
        let within = f64::from(self.ally_within).max(1.0);
        test(
            self.ally,
            facts.ally.map_or(0.0, |ally| 1.0 - ally / within),
        );
        Some(if all > 0.0 { sum / all } else { 0.0 })
    }
}

/// The search `object` has.
pub fn of(world: &World, object: Entity) -> Option<SpotSearchComponent> {
    let found = attachments::enabled_components_of::<SpotSearchComponent>(world, object);
    found.first().map(|&(_, search)| search.clone())
}

/// Where the friends of `npc` are.
fn friends(world: &World, npc: Entity) -> Vec<DVec3> {
    let team = |one: &NoticeableComponent| crate::senses::team(&one.team);
    let own = attachments::enabled_components_of::<NoticeableComponent>(world, npc);
    let Some(own) = own.first().map(|&(_, one)| team(one)) else {
        return Vec::new();
    };
    let attitudes = Attitudes::of(world);
    attachments::enabled_components::<NoticeableComponent>(world)
        .filter(|&(_, object, one)| {
            object != npc && attitudes.between(own, team(one)) == Attitude::Friendly
        })
        .filter_map(|(_, object, _)| senses::place(world, object))
        .collect()
}

/// The places `search` tries for `npc`, whose agent is `agent`, with their
/// scores, the best first. With `joined`, only those it can get to.
pub fn evaluate(
    world: &World,
    npc: Entity,
    agent: &NavAgentComponent,
    search: &SpotSearchComponent,
    target: Option<Goal>,
    joined: bool,
) -> Result<Vec<(DVec3, f64)>, String> {
    profiling::profile_scope!("NPCs::SpotSearch");
    let navigation = navigation::of(world).ok_or("the level has no navmesh")?;
    let navigation = navigation.read();
    let here = senses::place(world, npc).ok_or("the NPC is not in the level")?;
    let body = navigation
        .body_at(&agent.body, here)
        .ok_or("the project has no such body")?;
    let (mesh, height) = (&body.mesh, f64::from(body.body.height));
    let start = body.nearest(here, REACH, height);
    if joined && start.is_none() {
        return Err("the NPC is not on the navmesh".into());
    }

    // Nobody goes for a swim unasked.
    let swims = start.is_some_and(|start| body.is_swum(start));

    let (other, there) = match target {
        Some(Goal::Object(object)) => (Some(object), senses::place(world, object)),
        Some(Goal::Point(point)) => (None, Some(point)),
        None => (None, None),
    };
    if target.is_some() && there.is_none() {
        return Err("the target is not in the level".into());
    }
    let up = |at: DVec3| navigation.planets.up(at);
    let (eyes, _) = senses::heights(world, Some(npc));
    let (_, their_chest) = senses::heights(world, other);
    let ignore = [npc, other.unwrap_or(npc)];
    let (ground, solids) = (navigation.screens(), physics::of(world));
    let friends = if search.ally > 0.0 {
        friends(world, npc)
    } else {
        Vec::new()
    };

    let range = f64::from(search.range.max(1.0));
    let count = search.points.clamp(4, 128);
    let golden = 0.618_033_988_749_895;
    let around_up = up(here);
    let mut found: Vec<(DVec3, f64)> = (0..count)
        .filter_map(|n| {
            // Evenly over the disc.
            let part = (f64::from(n) + 0.5) / f64::from(count);
            let angle = f64::from(n) * golden * std::f64::consts::TAU;
            let away = way_around(around_up, angle) * range * part.sqrt();
            let place = body.nearest(here + away, HERE, range.max(height))?;
            if joined && !start.is_some_and(|start| mesh.is_joined(start, place)) {
                return None;
            }
            if body.is_swum(place) && !swims {
                return None;
            }
            let at = body.place(place);
            let facts = Facts {
                walk: at.distance(here),
                target: there.map(|there| at.distance(there)),
                seen: there.filter(|_| search.sight != 0.0).map(|there| {
                    let from = at + up(at) * eyes;
                    let to = there + up(there) * their_chest;
                    senses::is_clear(ground, solids, from, to, &ignore)
                }),
                height: (at - here).dot(around_up),
                ally: friends
                    .iter()
                    .map(|friend| friend.distance(at))
                    .min_by(f64::total_cmp),
            };
            Some((at, search.score(&facts)?))
        })
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(found)
}

/// The best place of `search` that there is a way to.
pub fn best(
    world: &World,
    npc: Entity,
    agent: &NavAgentComponent,
    search: &SpotSearchComponent,
    target: Option<Goal>,
) -> Result<DVec3, String> {
    let found = evaluate(world, npc, agent, search, target, true)?;
    let navigation = navigation::of(world).ok_or("the level has no navmesh")?;
    let navigation = navigation.read();
    let here = senses::place(world, npc).ok_or("the NPC is not in the level")?;
    let body = navigation
        .body_at(&agent.body, here)
        .ok_or("the project has no such body")?;
    found
        .into_iter()
        .take(WAYS)
        .map(|(at, _)| at)
        .find(|&at| {
            let way = body
                .search(here, at)
                .and_then(|search| search.finish(&body.mesh));
            way.is_ok_and(|way| !way.partial)
        })
        .ok_or_else(|| "there is no such place near".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(change: impl FnOnce(&mut SpotSearchComponent)) -> SpotSearchComponent {
        let mut search = SpotSearchComponent {
            near: 0.0,
            ..SpotSearchComponent::default()
        };
        change(&mut search);
        search
    }

    #[test]
    fn tests_are_weighed_into_one_score() {
        let facts = Facts {
            walk: 3.0,
            seen: Some(true),
            height: 5.0,
            ally: Some(5.0),
            ..Facts::default()
        };
        assert_eq!(search(|s| s.height = 1.0).score(&facts), Some(1.0));
        assert_eq!(search(|s| s.height = -1.0).score(&facts), Some(0.0));
        assert_eq!(search(|s| s.ally = 2.0).score(&facts), Some(0.5));
        let both = search(|s| (s.height, s.ally) = (3.0, 1.0));
        assert_eq!(both.score(&facts), Some(0.875));
        assert_eq!(search(|_| {}).score(&facts), Some(0.0));
    }

    #[test]
    fn a_must_leaves_places_out() {
        let seen = Facts {
            seen: Some(true),
            ..Facts::default()
        };
        assert_eq!(search(|s| s.sight = -1.0).score(&seen), Some(0.0));
        let hidden = search(|s| (s.sight, s.must) = (-1.0, true));
        assert_eq!(hidden.score(&seen), None);
        assert_eq!(search(|s| s.sight = 1.0).score(&seen), Some(1.0));
    }
}
