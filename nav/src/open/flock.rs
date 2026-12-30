//! Bodies in open space keep clear of each other, in every direction.
//!
//! Each takes on half of what it needs to miss another (all of it, where the
//! other does not give way): of the velocities that are fast enough for it that
//! leaves those on one side of a plane, one plane for each other body near it.
//! It takes the one nearest to what it wants. Both do the same sum, so neither
//! has to tell the other (optimal reciprocal collision avoidance; J. van den
//! Berg, S. Guy, M. Lin and D. Manocha, 2011).

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;

use glam::DVec3;

use crate::path::Quick;

/// Seconds ahead that a body looks out for others.
const AHEAD: f64 = 2.0;
/// Others it looks out for: the nearest.
const MOST: usize = 12;
/// Ways in which it looks for what is solid.
const WALLS: usize = 6;
const ALL: usize = WALLS + MOST;
/// Seconds in which it may come up to something solid at the soonest.
const WALL: f64 = 0.5;
/// Seconds in which two that touch come apart.
const APART: f64 = 0.25;
/// Seconds in which most of the way two are into each other is gone, and how
/// fast that may be, m/s.
const PUSHED: f64 = 0.05;
const FASTEST_PUSH: f64 = 4.0;
/// How far aside one far ahead is seen, as a share of the two bodies, and how
/// much of that is left for one that is near while the two stand still.
const KEEP_RIGHT: f64 = 0.1;
const STUCK: f64 = 0.3;

/// A body, as the others see it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flyer {
    /// Its middle.
    pub at: DVec3,
    pub velocity: DVec3,
    /// Of the ball around it.
    pub radius: f64,
    /// It gets out of the way as much as whoever looks at it does.
    pub gives_way: bool,
}

/// What one is free to do: the side of a plane that `out` points to.
#[derive(Clone, Copy, Debug)]
struct Plane {
    at: DVec3,
    out: DVec3,
}

impl Plane {
    /// How far a velocity is on the wrong side.
    fn off(&self, velocity: DVec3) -> f64 {
        self.out.dot(self.at - velocity)
    }
}

struct Line {
    at: DVec3,
    way: DVec3,
}

/// Everyone, by where they are.
#[derive(Clone, Debug, Default)]
pub struct Flock {
    all: Vec<Flyer>,
    /// The sides of the cubes they are kept by.
    cube: f64,
    /// The first in each cube, and who comes after each.
    first: HashMap<[i32; 3], u32, BuildHasherDefault<Quick>>,
    next: Vec<u32>,
    widest: f64,
}

const NOBODY: u32 = u32::MAX;

impl Flock {
    /// `reach`: how far most will have to look, metres. Of `others` those come
    /// after `all` that are near one of them.
    pub fn new(mut all: Vec<Flyer>, others: &[Flyer], reach: f64) -> Self {
        if !others.is_empty() {
            let cube = |at: DVec3| cube_of(at, reach.max(1.0) * 2.0);
            let placed = all.iter().filter(|one| one.at.is_finite());
            let middles: HashSet<[i32; 3], BuildHasherDefault<Quick>> =
                placed.map(|one| cube(one.at)).collect();
            let mut near: HashSet<[i32; 3], BuildHasherDefault<Quick>> = HashSet::default();
            for [x, y, z] in middles {
                for n in 0..27 {
                    near.insert([x + n % 3 - 1, y + n / 3 % 3 - 1, z + n / 9 - 1]);
                }
            }
            let others = others.iter().filter(|one| one.at.is_finite());
            all.extend(others.filter(|one| near.contains(&cube(one.at))));
        }
        let mut flock = Self {
            cube: reach.max(1.0),
            first: HashMap::default(),
            next: vec![NOBODY; all.len()],
            widest: all.iter().map(|one| one.radius).fold(0.0, f64::max),
            all,
        };
        for (number, one) in (0..).zip(&flock.all) {
            if one.at.is_finite() {
                let first = flock.first.insert(cube_of(one.at, flock.cube), number);
                flock.next[number as usize] = first.unwrap_or(NOBODY);
            }
        }
        flock
    }

    pub fn all(&self) -> &[Flyer] {
        &self.all
    }

    /// Those nearest to number `who` whose bodies are within `reach` of its
    /// own.
    fn near(&self, who: usize, reach: f64) -> ([(f64, u32); MOST], usize) {
        let mut near = [(f64::INFINITY, NOBODY); MOST];
        let mut count = 0;
        let me = self.all[who];
        let edge = DVec3::splat(reach + me.radius + self.widest);
        let (low, high) = (
            cube_of(me.at - edge, self.cube),
            cube_of(me.at + edge, self.cube),
        );
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let mut next = self.first.get(&[x, y, z]).copied().unwrap_or(NOBODY);
                    while let Some(other) = self.all.get(next as usize) {
                        let off = other.at.distance(me.at) - other.radius - me.radius;
                        if next as usize != who && off < reach && off < near[MOST - 1].0 {
                            let at = near.partition_point(|known| known.0 <= off);
                            near[at..].rotate_right(1);
                            near[at] = (off, next);
                            count = (count + 1).min(MOST);
                        }
                        next = self.next[next as usize];
                    }
                }
            }
        }
        (near, count)
    }

    /// The velocity for number `who`, of `most` metres a second at most, that is
    /// nearest to `wanted` and keeps it clear of the others. `walls` says how
    /// far it can go six ways before it meets something solid, each way of
    /// length 1; it is asked only where others are near.
    pub fn steer(
        &self,
        who: usize,
        wanted: DVec3,
        most: f64,
        walls: impl FnOnce() -> [(DVec3, f64); WALLS],
    ) -> DVec3 {
        let me = self.all[who];
        let (near, count) = self.near(who, most.max(me.velocity.length()) * AHEAD);
        let wanted = wanted.clamp_length_max(most);
        if count == 0 {
            return wanted;
        }
        let mut planes = [Plane {
            at: DVec3::ZERO,
            out: DVec3::ZERO,
        }; ALL];
        for (plane, (way, far)) in planes.iter_mut().zip(walls()) {
            *plane = Plane {
                at: way * (far.max(0.0) / WALL),
                out: -way,
            };
        }
        // Where it is too tight to be clear of all for so long, it sees to
        // what comes first.
        let mut ahead = AHEAD;
        loop {
            for (plane, (_, other)) in planes[WALLS..].iter_mut().zip(&near[..count]) {
                *plane = keep_off(&me, &self.all[*other as usize], ahead);
            }
            let planes = &planes[..WALLS + count];
            if ahead <= APART {
                return nearest(planes, WALLS, wanted, most);
            }
            if let (velocity, None) = within(planes, wanted, most, false) {
                return velocity;
            }
            ahead *= 0.5;
        }
    }

    /// Those whose bodies are within `reach` of number `who`'s: the nearest.
    pub fn touching(&self, who: usize, reach: f64) -> Vec<usize> {
        let (near, count) = self.near(who, reach);
        near[..count]
            .iter()
            .map(|&(_, other)| other as usize)
            .collect()
    }

    /// Whether a body of `radius` at `at` would touch nobody but number `who`.
    pub fn is_free(&self, who: usize, at: DVec3, radius: f64) -> bool {
        let mut all = self.all.iter().enumerate();
        !all.any(|(other, one)| other != who && one.at.distance(at) < radius + one.radius)
    }

    /// How number `who` is to be pushed off those it touches, whatever else it
    /// does: no velocity of its own. In a throng there is no room for all to
    /// be clear of each other.
    pub fn shove(&self, who: usize) -> DVec3 {
        let me = self.all[who];
        let (near, count) = self.near(who, 0.0);
        let push = near[..count].iter().map(|&(off, other)| {
            let other = self.all[other as usize];
            let share = if other.gives_way { 0.5 } else { 1.0 };
            let away = (me.at - other.at).try_normalize().unwrap_or(DVec3::Y);
            away * (-off * share / PUSHED)
        });
        push.sum::<DVec3>().clamp_length_max(FASTEST_PUSH)
    }
}

fn cube_of(at: DVec3, cube: f64) -> [i32; 3] {
    (at / cube).floor().as_ivec3().to_array()
}

/// What `me` is free to do for `other`, to be clear of it for `ahead` seconds.
fn keep_off(me: &Flyer, other: &Flyer, ahead: f64) -> Plane {
    let (to, going) = (other.at - me.at, me.velocity - other.velocity);
    let both = me.radius + other.radius;
    // Two that meet head on would stop before each other: from afar each sees
    // the other a bit to its left. Near it sees the other where it is, to pass
    // it closely, but two that hold each other would do so for good.
    let right = to.cross(DVec3::Y).try_normalize();
    let right = right.unwrap_or(DVec3::X * to.y.signum());
    let held = STUCK * (1.0 - going.length() / both).max(0.0);
    let far = ((to.length() / both - 1.0) * 0.25).clamp(held, 1.0);
    let to = to - right * (both * far * KEEP_RIGHT);
    let away = to.length_squared();
    let ball = |soon: f64| {
        let off = going - to * soon;
        let length = off.length();
        let out = off.try_normalize().unwrap_or(right);
        (out, both * soon - length)
    };
    let (out, more) = if away <= both * both {
        ball(1.0 / APART)
    } else {
        let off = going - to / ahead;
        let along = off.dot(to);
        if along < 0.0 && along * along > both * both * off.length_squared() {
            ball(1.0 / ahead)
        } else {
            // The side of the cone in which they would meet.
            let b = to.dot(going);
            let across = to.cross(going).length_squared();
            let c = going.length_squared() - across / (away - both * both);
            let soon = (b + (b * b - away * c).max(0.0).sqrt()) / away;
            ball(soon)
        }
    };
    let share = if other.gives_way { 0.5 } else { 1.0 };
    Plane {
        at: me.velocity + out * (more * share),
        out,
    }
}

const LEAST: f64 = 1e-9;

/// The velocity on the right side of all of `planes` that is nearest to
/// `wanted`, `most` long at most; where there is none, the one that is least
/// far on the wrong side of any but the first `walls`, which it keeps to.
fn nearest(planes: &[Plane], walls: usize, wanted: DVec3, most: f64) -> DVec3 {
    let (best, failed) = within(planes, wanted, most, false);
    let Some(failed) = failed else { return best };
    let mut best = best;
    let mut far = 0.0;
    for number in failed.max(walls)..planes.len() {
        let plane = planes[number];
        if plane.off(best) <= far {
            continue;
        }
        // Where it is as far on the wrong side of this one as of each before.
        let mut between = [plane; ALL];
        let mut count = walls;
        between[..walls].copy_from_slice(&planes[..walls]);
        for other in &planes[walls..number] {
            let line = other.out.cross(plane.out);
            let at = if line.length_squared() <= LEAST {
                if plane.out.dot(other.out) > 0.0 {
                    continue;
                }
                (plane.at + other.at) * 0.5
            } else {
                let way = line.cross(plane.out);
                let share = (other.at - plane.at).dot(other.out) / way.dot(other.out);
                plane.at + way * share
            };
            let out = (other.out - plane.out).normalize_or_zero();
            between[count] = Plane { at, out };
            count += 1;
        }
        let (next, failed) = within(&between[..count], plane.out, most, true);
        if failed.is_none() {
            best = next;
        }
        far = plane.off(best);
    }
    best
}

/// The best velocity that is on the right side of `planes`: nearest to
/// `wanted`, or furthest along it. With it, the first plane for which there is
/// none; it is the best for those before.
fn within(planes: &[Plane], wanted: DVec3, most: f64, along: bool) -> (DVec3, Option<usize>) {
    let mut best = if along {
        wanted * most
    } else {
        wanted.clamp_length_max(most)
    };
    for (number, plane) in planes.iter().enumerate() {
        if plane.off(best) > 0.0 {
            match on_plane(planes, number, wanted, most, along) {
                Some(next) => best = next,
                None => return (best, Some(number)),
            }
        }
    }
    (best, None)
}

/// The best velocity on plane `number` that the ones before it allow.
fn on_plane(
    planes: &[Plane],
    number: usize,
    wanted: DVec3,
    most: f64,
    along: bool,
) -> Option<DVec3> {
    let plane = planes[number];
    let off = plane.at.dot(plane.out);
    if off.abs() > most {
        return None;
    }
    let round = most * most - off * off;
    let middle = plane.out * off;
    let mut best = if along {
        let way = wanted - plane.out * wanted.dot(plane.out);
        middle + way.normalize_or_zero() * round.sqrt()
    } else {
        let on = wanted + plane.out * plane.off(wanted);
        if on.length_squared() > most * most {
            middle + (on - middle).normalize_or_zero() * round.sqrt()
        } else {
            on
        }
    };
    for (before, other) in planes[..number].iter().enumerate() {
        if other.off(best) <= 0.0 {
            continue;
        }
        let way = other.out.cross(plane.out);
        if way.length_squared() <= LEAST {
            return None;
        }
        let way = way.normalize();
        let on = way.cross(plane.out);
        let share = (other.at - plane.at).dot(other.out) / on.dot(other.out);
        let line = Line {
            at: plane.at + on * share,
            way,
        };
        best = on_line(&planes[..before], &line, wanted, most, along)?;
    }
    Some(best)
}

/// The best velocity on a line that `planes` allow.
fn on_line(planes: &[Plane], line: &Line, wanted: DVec3, most: f64, along: bool) -> Option<DVec3> {
    let middle = line.at.dot(line.way);
    let round = middle * middle + most * most - line.at.length_squared();
    if round < 0.0 {
        return None;
    }
    let (mut low, mut high) = (-middle - round.sqrt(), -middle + round.sqrt());
    for plane in planes {
        let over = plane.off(line.at);
        let toward = line.way.dot(plane.out);
        if toward * toward <= LEAST {
            if over > 0.0 {
                return None;
            }
            continue;
        }
        let share = over / toward;
        if toward > 0.0 {
            low = low.max(share);
        } else {
            high = high.min(share);
        }
        if low > high {
            return None;
        }
    }
    let share = if along {
        if wanted.dot(line.way) > 0.0 {
            high
        } else {
            low
        }
    } else {
        line.way.dot(wanted - line.at).clamp(low, high)
    };
    Some(line.at + line.way * share)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: u32) -> f64 {
        let bits = (n ^ (n >> 7)).wrapping_mul(0x9E37_79B1);
        let bits = (bits ^ (bits >> 15)).wrapping_mul(0x85EB_CA6B);
        f64::from(bits >> 8) / f64::from(1 << 24) * 2.0 - 1.0
    }

    fn any(n: u32) -> DVec3 {
        DVec3::new(noise(n * 3), noise(n * 3 + 1), noise(n * 3 + 2))
    }

    /// The best of very many velocities is no better than the one it takes.
    #[test]
    fn it_takes_the_best_there_is() {
        let (mut free, mut shut) = (0, 0);
        for n in 0..400 {
            let count = 1 + n as usize % 8;
            let planes: Vec<Plane> = (0..count as u32)
                .map(|k| {
                    let k = n * 40 + k;
                    let out = any(k + 9).normalize();
                    Plane {
                        at: any(k) * 0.8,
                        out,
                    }
                })
                .collect();
            let wanted = any(n + 77_000);
            let wanted = wanted.clamp_length_max(1.0);
            let took = nearest(&planes, 0, wanted, 1.0);
            assert!(took.length() < 1.0 + 1e-6);
            let worst = |velocity: DVec3| {
                let off = planes.iter().map(|plane| plane.off(velocity));
                off.fold(0.0, f64::max)
            };
            let off = worst(took);
            let tried = (0..4000)
                .map(|k| any(k + 100_000))
                .filter(|v| v.length() <= 1.0);
            let tried: Vec<DVec3> = tried.collect();
            if off < 1e-6 {
                free += 1;
                let better = |v: &&DVec3| {
                    worst(**v) == 0.0 && v.distance(wanted) < took.distance(wanted) - 1e-6
                };
                assert!(!tried.iter().any(|v| better(&v)), "{n}: {took}");
            } else {
                shut += 1;
                let least = tried
                    .iter()
                    .map(|&v| worst(v))
                    .fold(f64::INFINITY, f64::min);
                assert!(off < least + 1e-3, "{n}: {off} where {least} would do");
            }
        }
        assert!(free > 100 && shut > 50, "{free} and {shut}");
    }

    /// Fly `all` to `goals`, their middles no further than `room` from the
    /// line along x each way, and say how near two came to each other, as a
    /// share of what they need, and how far each is from where it goes.
    fn fly(all: &mut [Flyer], goals: &[DVec3], room: DVec3, seconds: f64) -> (f64, f64) {
        let (frame, speed, mut nearest) = (1.0 / 60.0, 5.0, f64::INFINITY);
        for _ in 0..(seconds / frame) as usize {
            let flock = Flock::new(all.to_vec(), &[], speed * AHEAD);
            for (who, one) in all.iter_mut().enumerate() {
                let wanted = (goals[who] - one.at).clamp_length_max(speed);
                let walls = || {
                    let [x, y, z] = DVec3::AXES;
                    let far = |way: DVec3| (way, way.abs().dot(room) - way.dot(one.at));
                    [x, -x, y, -y, z, -z].map(far)
                };
                let next = flock.steer(who, wanted, speed, walls);
                one.velocity += (next - one.velocity).clamp_length_max(20.0 * frame);
                one.at += (one.velocity + flock.shove(who)) * frame;
                one.at = one.at.clamp(-room, room);
            }
            for (who, one) in all.iter().enumerate() {
                for other in &all[..who] {
                    let need = one.radius + other.radius;
                    nearest = nearest.min(one.at.distance(other.at) / need);
                }
            }
        }
        let left = all
            .iter()
            .zip(goals)
            .map(|(one, goal)| one.at.distance(*goal));
        (nearest, left.fold(0.0, f64::max))
    }

    const WIDE: DVec3 = DVec3::splat(1e3);

    fn open() -> [(DVec3, f64); WALLS] {
        [(DVec3::X, 1e3); WALLS]
    }

    fn still(at: DVec3) -> Flyer {
        Flyer {
            at,
            velocity: DVec3::ZERO,
            radius: 0.5,
            gives_way: true,
        }
    }

    #[test]
    fn two_head_on_pass_each_other() {
        for way in [
            DVec3::X,
            DVec3::Y,
            DVec3::Z,
            DVec3::new(1.0, 2.0, -1.0).normalize(),
        ] {
            let ends = [way * -15.0, way * 15.0];
            let mut all = ends.map(still);
            let (near, left) = fly(&mut all, &[ends[1], ends[0]], WIDE, 10.0);
            assert!(near > 0.99, "{way}: {near}");
            assert!(left < 0.1, "{way}: {left}");
        }
    }

    #[test]
    fn two_that_touch_head_on_pass_each_other() {
        for way in [DVec3::X, DVec3::Y, DVec3::Z] {
            let mut all = [way * -0.5, way * 0.5].map(still);
            let (near, left) = fly(&mut all, &[way * 10.0, way * -10.0], WIDE, 8.0);
            assert!(near > 0.8, "{way}: {near}");
            assert!(left < 0.1, "{way}: {left}");
        }
    }

    #[test]
    fn one_that_touches_whoever_does_not_give_way_goes_round() {
        let mut one = still(DVec3::NEG_X);
        let mut other = still(DVec3::ZERO);
        other.gives_way = false;
        let (frame, mut near) = (1.0 / 60.0, f64::INFINITY);
        for _ in 0..600 {
            let flock = Flock::new(vec![one], &[other], 10.0);
            let wanted = (DVec3::X * 10.0 - one.at).clamp_length_max(5.0);
            let next = flock.steer(0, wanted, 5.0, open);
            one.velocity += (next - one.velocity).clamp_length_max(20.0 * frame);
            one.at += (one.velocity + flock.shove(0)) * frame;
            near = near.min(one.at.length());
        }
        let left = one.at.distance(DVec3::X * 10.0);
        assert!(near > 0.8 && left < 0.2, "{near} and {left}");
    }

    #[test]
    fn two_groups_pass_each_other_in_a_passage() {
        // Two abreast and two on top of each other, just.
        let room = DVec3::new(1e3, 0.6, 0.6);
        let place = |n: u32, side: f64| {
            let (row, up, across) = (f64::from(n / 4), n & 1, n >> 1 & 1);
            let at = DVec3::new(0.0, f64::from(up) - 0.5, f64::from(across) - 0.5);
            at * 1.1 + DVec3::X * side * (8.0 + row * 1.5)
        };
        let both = || (0..16).map(|n| (n / 2, if n % 2 == 0 { -1.0 } else { 1.0 }));
        let mut all: Vec<Flyer> = both().map(|(n, side)| still(place(n, side))).collect();
        let goals: Vec<DVec3> = both().map(|(n, side)| place(n, -side)).collect();
        let (near, _) = fly(&mut all, &goals, room, 15.0);
        assert!(near > 0.8, "{near}");
        // Who is there first may be in the way of who goes further.
        let is_there = |(one, goal): (&Flyer, &DVec3)| one.at.x * goal.x.signum() > 7.0;
        assert!(all.iter().zip(&goals).all(is_there), "{all:?}");
    }

    #[test]
    fn a_ball_of_them_changes_sides() {
        let on = |n: u32| {
            // Evenly over a ball.
            let up = 1.0 - (f64::from(n) + 0.5) / 30.0;
            let (sin, cos) = (f64::from(n) * 2.399_963).sin_cos();
            let across = (1.0 - up * up).sqrt();
            DVec3::new(cos * across, up, sin * across) * 20.0
        };
        let starts: Vec<DVec3> = (0..60).map(on).collect();
        let goals: Vec<DVec3> = starts.iter().map(|&at| -at).collect();
        let mut all: Vec<Flyer> = starts.iter().map(|&at| still(at)).collect();
        let (near, left) = fly(&mut all, &goals, WIDE, 25.0);
        // All of them want to be in the middle at once.
        assert!(near > 0.8, "{near}");
        assert!(left < 0.2, "{left}");
    }

    #[test]
    fn whoever_does_not_give_way_is_gone_round() {
        let mut all = [still(DVec3::X * -15.0), still(DVec3::ZERO)];
        all[1].gives_way = false;
        let flock = Flock::new(all.to_vec(), &[], 10.0);
        let away = DVec3::NEG_X * 5.0;
        assert_eq!(flock.steer(0, away, 5.0, open), away);
        let (mut one, frame, mut near) = (all[0], 1.0 / 60.0, f64::INFINITY);
        for _ in 0..600 {
            let flock = Flock::new(vec![one], &[all[1], still(DVec3::Y * 90.0)], 10.0);
            assert_eq!(flock.all().len(), 2, "one is far off");
            let wanted = (DVec3::X * 15.0 - one.at).clamp_length_max(5.0);
            one.velocity = flock.steer(0, wanted, 5.0, open);
            one.at += one.velocity * frame;
            near = near.min(one.at.length());
        }
        assert!(
            near > 0.99 && one.at.distance(DVec3::X * 15.0) < 0.2,
            "{near}"
        );
    }
}
