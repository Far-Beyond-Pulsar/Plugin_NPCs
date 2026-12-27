//! What an NPC is thinking, as lines: its way, what it sees and hears, and
//! the branch it is in as a text. Whoever draws them (the running game, the
//! editor) turns [`Line`]s into its own.

use glam::DVec3;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scene_model::{Name, Transform};
use pulsar_scenedb::{Entity, World};

use crate::activity::ActivitySpotComponent;
use crate::agent::{self, Goal, Status};
use crate::controller::Brain;
use crate::planets::{Ups, way_around};
use crate::query;
use crate::route::PatrolRouteComponent;
use crate::senses::{self, SensesComponent};
use crate::spawner::{self, SpawnerComponent};
use crate::{AiControllerComponent, NavAgentComponent};

mod letters;

pub type Color = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub from: DVec3,
    pub to: DVec3,
    pub color: Color,
}

const WAY: Color = [1.0, 0.85, 0.2, 1.0];
const ROUTE: Color = [0.29, 0.87, 0.5, 1.0];
const SIGHT: Color = [0.85, 0.85, 0.85, 0.6];
const HEARING: Color = [0.38, 0.65, 0.98, 0.35];
const NOISE: Color = [0.38, 0.65, 0.98, 1.0];
const ENEMY: Color = [0.95, 0.3, 0.3, 1.0];
const LOST: Color = [1.0, 0.6, 0.2, 1.0];
const TEXT: Color = [1.0, 1.0, 1.0, 1.0];
/// Things on the ground float this far above it, to be seen on it.
const LIFT: f64 = 0.08;
/// How many metres high a letter is for each metre it is away, and at least.
const LETTER: f64 = 0.014;
const SMALLEST: f64 = 0.12;

pub fn line(lines: &mut Vec<Line>, from: DVec3, to: DVec3, color: Color) {
    lines.push(Line { from, to, color });
}

/// Part of a circle on the ground: as far to both sides of `ahead`, which is
/// level where up is `up`, as `half` (radians).
fn bow(
    lines: &mut Vec<Line>,
    middle: DVec3,
    [ahead, up]: [DVec3; 2],
    radius: f64,
    half: f64,
    color: Color,
) {
    let steps = ((half * 16.0).ceil() as u32).clamp(4, 48);
    let at = |step: u32| {
        let angle = half * (2.0 * f64::from(step) / f64::from(steps) - 1.0);
        middle + aside(ahead, up, angle) * radius
    };
    (0..steps).for_each(|step| line(lines, at(step), at(step + 1), color));
}

/// `ahead` turned to the left.
fn aside(ahead: DVec3, up: DVec3, angle: f64) -> DVec3 {
    ahead * angle.cos() + up.cross(ahead) * angle.sin()
}

/// A circle on the ground, where up is `up`.
pub fn ring(lines: &mut Vec<Line>, middle: DVec3, up: DVec3, radius: f64, color: Color) {
    let ways = [way_around(up, 0.0), up];
    bow(lines, middle, ways, radius, std::f64::consts::PI, color);
}

/// Where a text is seen from: the eye, and what is right and up for it.
#[derive(Clone, Copy, Debug)]
pub struct Eye {
    pub at: DVec3,
    pub right: DVec3,
    pub up: DVec3,
}

/// Lines of text over `at`, as large from far as from near.
fn text(lines: &mut Vec<Line>, at: DVec3, eye: Eye, rows: &[(String, Color)]) {
    let high = (at.distance(eye.at) * LETTER).max(SMALLEST);
    let unit = high / letters::HEIGHT;
    for (row, (text, color)) in rows.iter().rev().enumerate() {
        let base = at + eye.up * high * 1.6 * row as f64;
        let wide = text.chars().count() as f64 * letters::STEP * unit;
        let start = base - eye.right * wide * 0.5;
        for (index, letter) in text.chars().enumerate() {
            let left = start + eye.right * (index as f64 * letters::STEP * unit);
            let place = |[x, y]: [f64; 2]| left + (eye.right * x + eye.up * y) * unit;
            for [from, to] in letters::strokes(letter) {
                line(lines, place(from), place(to), *color);
            }
        }
    }
}

/// How far `npc` senses, and its patrol: what its author set.
pub fn settings(world: &World, npc: Entity, lines: &mut Vec<Line>) {
    let Some(matrix) = world_matrix_of(world, npc) else {
        return;
    };
    let here = matrix.w_axis.truncate();
    let up = Ups::of(world).at(here);
    let here = here + up * LIFT;
    let ahead = -matrix.z_axis.truncate();
    let ahead = ahead.reject_from_normalized(up).try_normalize();
    let ahead = ahead.unwrap_or_else(|| way_around(up, 0.0));
    for (_, spot) in attachments::enabled_components_of::<ActivitySpotComponent>(world, npc) {
        // One ring, and one more for each it holds beyond the first.
        for n in 0..spot.holds.clamp(1, 8) {
            ring(lines, here, up, 0.35 + 0.1 * f64::from(n), ROUTE);
        }
        line(lines, here, here + ahead * 0.8, ROUTE);
    }
    search(world, npc, lines);
    for (_, spawner) in attachments::enabled_components_of::<SpawnerComponent>(world, npc) {
        ring(lines, here, up, f64::from(spawner.radius), ROUTE);
    }
    for (_, senses) in attachments::enabled_components_of::<SensesComponent>(world, npc) {
        let sight = f64::from(senses.sight);
        let half = f64::from(senses.angle.clamp(0.0, 360.0)).to_radians() * 0.5;
        bow(lines, here, [ahead, up], sight, half, SIGHT);
        if senses.angle < 360.0 {
            for angle in [-half, half] {
                let edge = here + aside(ahead, up, angle) * sight;
                line(lines, here, edge, SIGHT);
            }
        }
        ring(lines, here, up, f64::from(senses.hearing), HEARING);
    }
}

/// The places a spot search of `object` tries, from there, each with its
/// score out of 100 above a bar of that height. The best has a ring of its own.
pub fn search(world: &World, object: Entity, lines: &mut Vec<Line>) {
    let Some(search) = query::of(world, object) else {
        return;
    };
    let target = spawner::find_object(world, &search.preview_target).map(Goal::Object);
    let agent = attachments::enabled_components_of::<NavAgentComponent>(world, object);
    let agent = agent
        .first()
        .map_or_else(Default::default, |&(_, agent)| agent.clone());
    let Ok(found) = query::evaluate(world, object, &agent, &search, target, false) else {
        return;
    };
    let ups = Ups::of(world);
    for (n, &(at, score)) in found.iter().enumerate() {
        let up = ups.at(at);
        let low = at + up * LIFT;
        let part = score as f32;
        let color = [1.0 - part, part, 0.2, 1.0];
        let top = low + up * (0.1 + score);
        ring(lines, low, up, 0.15, color);
        line(lines, low, top, color);
        if n == 0 {
            ring(lines, low, up, 0.4, color);
        }
        let eye = Eye {
            at: top,
            right: DVec3::X,
            up,
        };
        let number = format!("{:.0}", score * 100.0);
        text(lines, top + up * 0.05, eye, &[(number, color)]);
    }
}

/// A patrol where its object is.
pub fn route(world: &World, object: Entity, lines: &mut Vec<Line>) {
    let ups = Ups::of(world);
    let Some(matrix) = world_matrix_of(world, object) else {
        return;
    };
    for (_, route) in attachments::enabled_components_of::<PatrolRouteComponent>(world, object) {
        let point = |at: [f32; 3]| matrix.transform_point3(DVec3::from_array(at.map(f64::from)));
        let points: Vec<DVec3> = route
            .points
            .iter()
            .map(|p| point(p.position))
            .map(|at| at + ups.at(at) * LIFT)
            .collect();
        for &at in &points {
            ring(lines, at, ups.at(at), 0.3, ROUTE);
        }
        let joined = points.windows(2).map(|ends| (ends[0], ends[1]));
        let back = points.last().copied().zip(points.first().copied());
        let back = back.filter(|_| route.at_the_end == crate::route::RouteEnd::Loop);
        for (from, to) in joined.chain(back) {
            line(lines, from, to, ROUTE);
        }
    }
}

/// What `npc` has in mind now.
fn thoughts(world: &World, npc: Entity, eye: Eye, lines: &mut Vec<Line>) {
    let Some(here) = senses::place(world, npc) else {
        return;
    };
    let name = |object: Entity| {
        let name = world.get::<Name>(object).map(|name| name.0.clone());
        name.unwrap_or_default()
    };
    let mut rows = vec![(name(npc), TEXT)];
    let mut say = |text: String, color| rows.push((text, color));

    let (eyes, _) = senses::heights(world, Some(npc));
    let ups = Ups::of(world);
    let up = ups.at(here);
    let eyes = here + up * eyes;
    let lifted = |at: DVec3| at + ups.at(at) * LIFT;
    let known = senses::known(world, npc);
    for &(who, at, plain) in &known.seen {
        let (_, chest) = senses::heights(world, Some(who));
        let color = if plain { ENEMY } else { LOST };
        line(lines, eyes, at + ups.at(at) * chest, color);
        ring(lines, lifted(at), ups.at(at), 0.4, color);
    }
    match &known.seen[..] {
        [] => {}
        [(who, _, true)] => say(format!("sees {}", name(*who)), ENEMY),
        [(who, _, false)] => say(format!("lost {}", name(*who)), LOST),
        many => {
            let plain = many.iter().filter(|(_, _, plain)| *plain).count();
            say(format!("sees {plain}, lost {}", many.len() - plain), ENEMY);
        }
    }
    if let Some(at) = known.heard {
        ring(lines, lifted(at), ups.at(at), 0.3, NOISE);
        ring(lines, lifted(at), ups.at(at), 0.6, NOISE);
        line(lines, eyes, lifted(at), NOISE);
        say("heard something".into(), NOISE);
    }

    for (instance, _) in attachments::enabled_components_of::<AiControllerComponent>(world, npc) {
        let Some(brain) = world.get::<Brain>(instance) else {
            continue;
        };
        if let Some(problem) = &brain.problem {
            say(problem.chars().take(48).collect(), ENEMY);
        }
        say(brain.branch(), WAY);
        for plan in brain.plans() {
            say(plan.chars().take(48).collect(), WAY);
        }
    }

    for (instance, _) in attachments::enabled_components_of::<NavAgentComponent>(world, npc) {
        let ahead = agent::ahead(world, instance);
        let mut from = here;
        for &to in &ahead {
            line(lines, lifted(from), lifted(to), WAY);
            from = to;
        }
        if !ahead.is_empty() {
            ring(lines, lifted(from), ups.at(from), 0.3, WAY);
        }
        if let Status::Failed(why) = agent::status(world, instance) {
            say(why.chars().take(48).collect(), ENEMY);
        }
    }
    text(lines, eyes + up * 0.5, eye, &rows);
}

/// What the `most` NPCs nearest to the eye think, at most `far` metres off.
pub fn nearest(world: &World, eye: Eye, far: f64, most: usize) -> Vec<Line> {
    profiling::profile_scope!("NPCs::Show");
    let all = attachments::enabled_components::<AiControllerComponent>(world);
    let mut near: Vec<(f64, Entity)> = all
        .filter_map(|(_, npc, _)| {
            let at = DVec3::from_array(world.get::<Transform>(npc)?.load().position);
            let at = senses::place(world, npc).unwrap_or(at);
            Some((at.distance(eye.at), npc))
        })
        .filter(|&(away, _)| away <= far)
        .collect();
    near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut lines = Vec::new();
    for (_, npc) in near.into_iter().take(most) {
        settings(world, npc, &mut lines);
        thoughts(world, npc, eye, &mut lines);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_stands_over_its_middle_as_large_from_afar() {
        let look = |away: f64| {
            let eye = Eye {
                at: DVec3::Z * away,
                right: DVec3::X,
                up: DVec3::Y,
            };
            let mut lines = Vec::new();
            text(&mut lines, DVec3::ZERO, eye, &[("Guard 7".into(), TEXT)]);
            let ends = lines.iter().flat_map(|line| [line.from, line.to]);
            let (low, high) = ends.fold((DVec3::MAX, DVec3::MIN), |(low, high), at| {
                (low.min(at), high.max(at))
            });
            assert!((low.x + high.x).abs() < (high.x - low.x) * 0.1);
            (high - low) / away
        };
        assert!(look(20.0).distance(look(80.0)) < 1e-9);
    }

    #[test]
    fn a_ring_is_closed() {
        let mut lines = Vec::new();
        ring(&mut lines, DVec3::ONE, DVec3::Y, 2.0, TEXT);
        assert!(lines[0].from.distance(lines.last().unwrap().to) < 1e-9);
        assert!(
            lines
                .iter()
                .all(|l| (l.from.distance(DVec3::ONE) - 2.0).abs() < 1e-9)
        );
    }
}
