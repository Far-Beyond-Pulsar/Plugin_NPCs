//! Good places to go: any, one that is hidden, one further away, one with a
//! view.
//!
//! Places around the NPC are tried, the best first, until one is what was
//! asked for and there is a way to it. Few are looked at closely, so asking
//! costs about as much as a few looks of its senses.

use glam::DVec3;
use npcs_nav::Path;
use physics_api::world as physics;
use pulsar_scenedb::{Entity, World};

use crate::agent::{Goal, NavAgentComponent};
use crate::navigation::{self, REACH};
use crate::planets::way_around;
use crate::senses;

/// Places tried, and those of them a way is looked for.
const TRIED: usize = 32;
const WAYS: usize = 6;
/// A place this near, metres, is where it is already.
const HERE: f64 = 1.0;
/// It does not pass whoever it is wary of nearer than this, metres.
const BERTH: f64 = 2.0;
/// The way may be this many times as long as the range.
const DETOUR: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    Any,
    /// Not seen from there.
    Hidden(Goal),
    /// Further from there than here.
    Away(Goal),
    /// It sees that from there.
    View(Goal),
}

/// Numbers from 0 to 1, the same ones from the same `state` (splitmix64).
pub(crate) fn random(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((mixed ^ (mixed >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// A place within `range` metres of `around` for `npc`, whose agent is `agent`.
pub fn find(
    world: &World,
    npc: Entity,
    agent: &NavAgentComponent,
    around: DVec3,
    range: f64,
    want: Want,
    seed: &mut u64,
) -> Result<DVec3, String> {
    profiling::profile_scope!("NPCs::FindSpot");
    let navigation = navigation::of(world).ok_or("the level has no navmesh")?;
    let navigation = navigation.read();
    let here = senses::place(world, npc).ok_or("the NPC is not in the level")?;
    let body = navigation
        .body_at(&agent.body, here)
        .ok_or("the project has no such body")?;
    let (mesh, height) = (&body.mesh, f64::from(body.body.height));
    let start = body
        .nearest(here, REACH, height)
        .ok_or("the NPC is not on the navmesh")?;

    // Nobody goes for a swim unasked.
    let swims = body.is_swum(start);

    let threat = match want {
        Want::Any => None,
        Want::Hidden(from) | Want::Away(from) | Want::View(from) => Some(from),
    };
    let (other, there) = match threat {
        Some(Goal::Object(object)) => (Some(object), senses::place(world, object)),
        Some(Goal::Point(point)) => (None, Some(point)),
        None => (None, None),
    };
    if threat.is_some() && there.is_none() {
        return Err("what it minds is not in the level".into());
    }
    let there = there.unwrap_or(here);
    let now = there.distance(here);

    let up_around = navigation.planets.up(around);
    let turn = random(seed);
    let mut places: Vec<_> = (0..TRIED)
        .filter_map(|n| {
            // Evenly over the disc, turned another way each time.
            let (part, angle) = if want == Want::Any {
                (random(seed), random(seed))
            } else {
                let golden = 0.618_033_988_749_895;
                ((n as f64 + 0.5) / TRIED as f64, turn + n as f64 * golden)
            };
            let way = way_around(up_around, angle * std::f64::consts::TAU);
            let place =
                body.nearest(around + way * range * part.sqrt(), HERE, range.max(height))?;
            if body.is_swum(place) && !swims {
                return None;
            }
            let at = body.place(place);
            (at.distance(here) > HERE && mesh.is_joined(start, place)).then_some(at)
        })
        .collect();
    match want {
        Want::Any => {}
        Want::Hidden(_) | Want::View(_) => places.sort_by(|a, b| {
            here.distance_squared(*a)
                .total_cmp(&here.distance_squared(*b))
        }),
        Want::Away(_) => {
            places.retain(|place| place.distance(there) > now + HERE);
            places.sort_by(|a, b| {
                there
                    .distance_squared(*b)
                    .total_cmp(&there.distance_squared(*a))
            });
        }
    }

    let up = |at: DVec3| navigation.planets.up(at);
    let (eyes, chest) = senses::heights(world, Some(npc));
    let (their_eyes, their_chest) = senses::heights(world, other);
    let ignore = [npc, other.unwrap_or(npc)];
    let (ground, solids) = (navigation.screens(), physics::of(world));
    let clear = |from: DVec3, to: DVec3| senses::is_clear(ground, solids, from, to, &ignore);
    let is_right = |place: DVec3| match want {
        Want::Any | Want::Away(_) => true,
        Want::Hidden(_) => {
            let (from, up) = (there + up(there) * their_eyes, up(place));
            !clear(from, place + up * eyes) && !clear(from, place + up * chest)
        }
        Want::View(_) => clear(place + up(place) * eyes, there + up(there) * their_chest),
    };
    let berth = match want {
        Want::Hidden(_) | Want::Away(_) => BERTH.min(now * 0.5),
        Want::Any | Want::View(_) => 0.0,
    };
    let is_good_way = |way: &Path| {
        let corners = way.points.iter().map(|corner| body.to_world(corner.point));
        let corners: Vec<DVec3> = corners.collect();
        !way.partial && way.length <= range * DETOUR && nearest(there, &corners) >= berth
    };
    places
        .into_iter()
        .filter(|&place| is_right(place))
        .take(WAYS)
        .find(|&place| {
            let way = body
                .search(here, place)
                .and_then(|search| search.finish(mesh));
            way.is_ok_and(|way| is_good_way(&way))
        })
        .ok_or_else(|| "there is no such place near".into())
}

/// How near `points`, walked one after the other, come to `to`.
fn nearest(to: DVec3, points: &[DVec3]) -> f64 {
    let ways = points.windows(2).map(|ends| {
        let way = ends[1] - ends[0];
        let along = (to - ends[0]).dot(way) / way.length_squared().max(1e-9);
        to.distance(ends[0] + way * along.clamp(0.0, 1.0))
    });
    ways.fold(f64::INFINITY, f64::min)
}
