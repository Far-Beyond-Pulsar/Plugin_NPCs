//! Finding the ways of all who are going somewhere, within what a frame has
//! time for.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::Instant;

use glam::DVec3;
use npcs_nav::mesh::PolygonId;
use npcs_nav::walk::Route;
use npcs_nav::{Navmesh, PathProblem, Search, Ways};
use pulsar_scenedb::World;
use rayon::iter::{ParallelBridge, ParallelIterator};

use super::{FOLLOW, Goal, Going, Status, Walker, position};
use crate::budget::Part;
use crate::navigation::{ForBody, Navigation, REACH};

/// How many polygons a search looks at before another has its turn.
const SEARCH_AT_ONCE: usize = 1024;
/// Seconds between looking for a better way while the level or the target
/// moves.
pub(super) const LOOK_AGAIN: f32 = 0.5;
/// A way further than ground is built goes in stages of so many metres, and
/// less by so many where nobody can stand. The next is looked for when so much
/// is left of one.
const STAGE: f64 = 512.0;
const STEP_BACK: f64 = 32.0;
const NEXT_STAGE: f64 = 256.0;
/// The same once the way being walked is gone: the ground on it was dug.
const LOOK_AGAIN_LOST: f32 = 0.05;
/// The same when the ground changed, but not where the way leads: there may be
/// a shorter one.
const LOOK_AGAIN_ELSEWHERE: f32 = 3.0;

/// Ways found to where several are going, by that polygon of that navmesh.
#[derive(Default)]
pub(super) struct Shared(HashMap<(usize, PolygonId), Known>);

#[derive(Default)]
struct Known {
    ways: Ways,
    /// Seconds: the ground may offer a shorter one by now.
    age: f32,
}

/// Whether it is going somewhere and has no way there.
fn is_lost(walker: &Walker) -> bool {
    let going = &walker.going;
    going.goal.is_some()
        && match &going.route {
            None => true,
            Some(route) => going.place.is_some() && route.is_lost(),
        }
}

/// Begin the searches that are due and go on with those under way.
pub(super) fn search(
    world: &World,
    navigation: &Navigation,
    shared: &mut Shared,
    walkers: &mut [Vec<Walker>],
    seconds: f32,
) {
    profiling::profile_scope!("NPCs::Paths");
    shared.0.retain(|_, known| {
        known.age += seconds;
        known.age < LOOK_AGAIN_ELSEWHERE
    });
    let mut due = Vec::new();
    for walker in walkers.iter_mut().flatten() {
        walker.going.since += walker.seconds as f32;
        let Some(body) = walker.body else {
            continue;
        };
        let lost = is_lost(walker);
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
        Some(((body, goal), &mut *walker.going))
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
pub(super) fn in_time<T: Send, R: Send>(
    all: Vec<T>,
    work: impl Fn(T) -> Option<R> + Sync + Send,
) -> Vec<R> {
    let (started, time) = (Instant::now(), Part::Ways.time() / 2);
    let mut all = all.into_iter();
    let first = all.next().and_then(&work);
    if all.len() == 0 {
        return first.into_iter().collect();
    }
    let mut done: Vec<R> = all
        .take_while(|_| started.elapsed() < time)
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
    let going = &mut *walker.going;
    let goal = going.goal.filter(|_| going.crossing.is_none())?;
    let mesh = navigation.mesh(walker.body?)?;
    let ground = walker.ground;
    let target = match goal {
        Goal::Point(point) => going.point.or(Some(ground.to_space(point))),
        Goal::Object(object) => position(world, object).map(|at| ground.to_space(at)),
    };
    let Some(target) = target else {
        going.end(Status::Failed("what it follows is gone".into()));
        return None;
    };
    let is_far = ground.is_far(walker.position, target);
    let moved = if is_far && going.is_stage {
        ground.grid.around_to(walker.position, going.aim) < NEXT_STAGE
    } else {
        is_far != going.is_stage || target.distance(going.aim) > FOLLOW
    };
    if !moved {
        going.is_old_way = false;
    }
    let changed = going.revision != mesh.revision();
    let route = going.route.as_ref();
    let wait = if changed && (lost || route.is_some_and(|route| route.is_stale(mesh))) {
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
    let going = &mut *walker.going;
    let Some((number, body)) = (walker.body).zip(walker.body.map(|body| &navigation.bodies[body]))
    else {
        return;
    };
    let from = walker.ground.lowered(walker.position, going.rides);
    (going.since, going.revision) = (0.0, body.mesh.revision());
    going.is_old_way = false;
    let is_coming = || navigation.is_coming(number, from, to);
    if !walker.ground.is_far(from, to) {
        match body.search_in_space(from, to) {
            Ok(search) => {
                (going.search, going.aim) = (Some(Box::new(search)), to);
                going.is_stage = false;
                return;
            }
            Err(_) if is_coming() => {}
            Err(problem) => return going.end(Status::Failed(problem.to_string())),
        }
    }
    // As far as there is ground to go on, until there is more of it.
    going.is_stage = true;
    let on_planet = body.planet().is_some();
    let way = on_planet.then(|| stage(body, from, to));
    match way.flatten() {
        Some((at, search)) => (going.search, going.aim) = (Some(Box::new(search)), at),
        None if is_coming() => going.aim = from,
        None => going.end(Status::Failed("there is no way there".into())),
    }
}

/// Where to go first on a planet when `goal` is out of reach yet: as far along the straight
/// way there as there is ground to go on.
fn stage(body: &ForBody, from: DVec3, goal: DVec3) -> Option<(DVec3, Search)> {
    let (mesh, grid) = (&body.mesh, body.mesh.grid());
    let start = mesh.nearest(grid.to_map(from), REACH, body.body.height.into())?;
    let (ahead, far) = (goal.normalize(), grid.around_to(from, goal));
    let first = Some(far.min(STAGE));
    let mut all = std::iter::successors(first, |metres| {
        Some(metres - STEP_BACK).filter(|&metres| metres > 0.0)
    });
    all.find_map(|metres| {
        let at = from.normalize().slerp(ahead, metres / far) * from.length();
        let place = mesh.nearest(grid.to_map(at), REACH * 2.0, f64::INFINITY)?;
        mesh.is_joined(start, place).then(|| {
            let search = Search::between(mesh, start, place);
            (grid.to_space(place.point), search)
        })
    })
}

/// The search when it found a way, `None` in its place when the way it found
/// is gone already.
fn go_on_searching(mesh: &Navmesh, ways: &Ways, going: &mut Going) -> Option<Option<Box<Search>>> {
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

#[cfg(test)]
mod tests {
    use pulsar_scenedb::Entity;

    use super::super::{Trip, drive, end_of_way, move_to, status, stop, travel};
    use super::*;
    use crate::agent::{NavAgentComponent, OnItsWay};
    use crate::build::tests::{object, streaming_game};
    use crate::navigation;

    const FRAME: f32 = 1.0 / 60.0;
    const START: DVec3 = DVec3::new(-10.0, 0.0, 0.0);
    const OLD: DVec3 = DVec3::new(10.0, 0.0, 0.0);
    const NEW: DVec3 = DVec3::new(-10.0, 0.0, 10.0);

    fn walker() -> (World, Entity, Entity) {
        let mut world = streaming_game();
        let agent = NavAgentComponent::default();
        let (object, agent) = object(&mut world, START, "NavAgentComponent", agent);
        (world, object, agent)
    }

    fn going<R>(world: &World, agent: Entity, of: impl FnOnce(&mut Going) -> R) -> R {
        let on = world.get::<OnItsWay>(agent).expect("it was sent somewhere");
        of(&mut on.0.borrow_mut())
    }

    /// Send it to [`OLD`] and leave the search for the way there under way.
    fn searching(world: &mut World, agent: Entity) {
        move_to(world, agent, Goal::Point(OLD)).unwrap();
        let navigation = navigation::of(world).expect("the level has a navmesh");
        let navigation = navigation.read();
        let body = &navigation.bodies[0];
        let search = body.search_in_space(START, OLD).expect("there is a way");
        going(world, agent, |going| {
            going.search = Some(Box::new(search));
            (going.aim, going.revision) = (OLD, body.mesh.revision());
            (going.since, going.body) = (0.0, Some(0));
        });
    }

    fn walk(world: &mut World, seconds: f32) {
        for _ in 0..(seconds / FRAME) as usize {
            drive(world, FRAME);
        }
    }

    fn at(world: &World, object: Entity) -> DVec3 {
        position(world, object).expect("it is somewhere")
    }

    #[test]
    fn a_search_for_a_goal_it_was_sent_away_from_is_dropped() {
        let (mut world, object, agent) = walker();
        searching(&mut world, agent);
        travel(&mut world, agent, Goal::Point(NEW), Trip::default()).unwrap();
        assert!(going(&world, agent, |going| going.search.is_none()));
        walk(&mut world, 15.0);
        assert_eq!(status(&world, agent), Status::Arrived);
        let end = at(&world, object);
        assert!(end.distance(NEW) < 0.6, "{end}");
    }

    #[test]
    fn a_search_that_is_cancelled_moves_nobody() {
        let (mut world, object, agent) = walker();
        searching(&mut world, agent);
        stop(&mut world, agent);
        assert!(going(&world, agent, |going| {
            going.search.is_none() && going.route.is_none()
        }));
        walk(&mut world, 3.0);
        assert_eq!(status(&world, agent), Status::Idle);
        let end = at(&world, object);
        assert!(end.distance(START) < 0.1, "{end}");
    }

    /// With more to search than a frame has time for, the old way may end
    /// before the search for the new goal begins.
    #[test]
    fn the_end_of_the_old_way_is_no_arrival_at_a_new_goal() {
        let (mut world, _, agent) = walker();
        move_to(&mut world, agent, Goal::Point(OLD)).unwrap();
        walk(&mut world, 0.5);
        assert!(going(&world, agent, |going| going.route.is_some()));
        move_to(&mut world, agent, Goal::Point(NEW)).unwrap();
        going(&world, agent, |going| end_of_way(going, |_| false));
        assert_eq!(status(&world, agent), Status::Moving);
        assert!(going(&world, agent, |going| going.goal.is_some()));
    }

    /// One sent a hair beside where it was going needs no new way to arrive.
    #[test]
    fn a_goal_beside_the_old_one_keeps_the_way() {
        let (mut world, object, agent) = walker();
        move_to(&mut world, agent, Goal::Point(OLD)).unwrap();
        walk(&mut world, 0.5);
        move_to(&mut world, agent, Goal::Point(OLD + DVec3::X * 0.1)).unwrap();
        walk(&mut world, 0.1);
        assert!(!going(&world, agent, |going| going.is_old_way));
        walk(&mut world, 15.0);
        assert_eq!(status(&world, agent), Status::Arrived);
        let end = at(&world, object);
        assert!(end.distance(OLD) < 0.6, "{end}");
    }
}
