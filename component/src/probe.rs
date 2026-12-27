//! What the editor's Navigation mode shows of a level's navigation, and the
//! path it tries. The mode writes what the pointer does, on the frame's
//! thread; the panel and the lines drawn on the level read it.

use std::sync::Arc;
use std::time::Instant;

use glam::DVec3;
use npcs_nav::build::Solid;
use npcs_nav::{Path, PathProblem};
use pulsar_scenedb::Entity;

use crate::navigation::Navigation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// Drag from A to B and see the way.
    #[default]
    TestPath,
    BlockArea,
    PaintGround,
    AddLink,
    /// Drag what the selected NPC is set to: see [`crate::adjust`].
    Adjust,
}

#[derive(Default)]
pub struct Probe {
    /// The Navigation mode is open.
    pub on: bool,
    pub tool: Tool,
    /// Whose navmesh is shown; empty for the first.
    pub body: String,
    pub from: Option<DVec3>,
    pub to: Option<DVec3>,
    pub route: Option<Result<Path, PathProblem>>,
    /// What the other tools are dragging out.
    pub drag: Option<[DVec3; 2]>,
    /// A drag that ended, for the panel to make into an object.
    pub finished: Option<(Tool, [DVec3; 2])>,
    /// Where the level is seen from: what is near it is drawn first.
    pub eye: DVec3,
    /// Tiles still to look at, and whether some are being built.
    pub waiting: usize,
    pub building: bool,
    /// Bumped by every change of what is shown.
    pub changes: u64,
    /// The mesh's revision and `changes` as last drawn on the level; `None`
    /// while nothing is.
    pub drawn: Option<(u64, u64)>,
    /// When the builder has to run next though nothing else changes: an edit
    /// settles, or a mesh that was still loading is looked at again.
    pub(crate) wake: Option<Instant>,
    pub(crate) solids: Vec<(Option<Entity>, Arc<Solid>, DVec3, DVec3)>,
    moves_from: bool,
    released: bool,
    tried: Option<(u64, u64)>,
}

impl Probe {
    /// The pointer went down; its rays follow.
    pub fn press(&mut self) {
        self.released = false;
        self.drag = None;
    }

    pub fn release(&mut self) {
        self.released = true;
    }

    /// How far along the ray, in lengths of `direction`, it first meets a
    /// collider of the level, or of a planet in whose frame it is.
    fn hit(&self, planet: Option<Entity>, from: DVec3, direction: DVec3) -> Option<f64> {
        let meets = |low: DVec3, high: DVec3| {
            let (a, b) = ((low - from) / direction, (high - from) / direction);
            let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
            near <= far && far >= 0.0
        };
        self.solids
            .iter()
            .filter(|(on, _, low, high)| *on == planet && meets(*low, *high))
            .filter_map(|(_, solid, ..)| solid.hit(from, direction))
            .reduce(f64::min)
    }

    /// The pointer is over `at`, seen from the eye.
    fn point(&mut self, eye: DVec3, at: DVec3, start: bool) {
        self.changes += 1;
        if self.tool != Tool::TestPath {
            match &mut self.drag {
                Some([_, end]) if !start => *end = at,
                drag => *drag = Some([at, at]),
            }
            return;
        }
        if start {
            // Within about a thumb's width of an end: that end is meant.
            let near = |end: Option<DVec3>| {
                end.is_some_and(|end| end.distance(at) < eye.distance(end) * 0.03)
            };
            self.moves_from = near(self.from);
            let fresh = self.from.is_none() || self.to.is_some();
            if !self.moves_from && !near(self.to) && fresh {
                (self.from, self.to) = (Some(at), None);
                return;
            }
        }
        if self.moves_from {
            self.from = Some(at);
        } else if start
            || self.to.is_some()
            || self.from.is_some_and(|from| from.distance(at) > 0.5)
        {
            self.to = Some(at);
        }
    }

    /// Begin again.
    pub fn clear(&mut self) {
        (self.from, self.to, self.route, self.drag) = (None, None, None, None);
        self.changes += 1;
    }
}

impl Navigation {
    /// The pointer is over what `direction` points at, from the eye: a
    /// collider, or ground that is walked on.
    pub fn point(&mut self, eye: DVec3, direction: DVec3, start: bool) {
        self.probe.eye = eye;
        let bodies = self.all_of(&self.probe.body);
        let ground = bodies.filter_map(|body| body.hit(eye, direction));
        let on_planets = self.planets.all().iter().filter_map(|planet| {
            let direction = planet.at.rotation.inverse() * direction;
            let eye = planet.at.to_local(eye);
            self.probe.hit(Some(planet.object), eye, direction)
        });
        let hits = self.probe.hit(None, eye, direction).into_iter();
        if let Some(near) = hits.chain(on_planets).chain(ground).reduce(f64::min) {
            self.probe.point(eye, eye + direction * near, start);
        }
    }

    /// The mesh's revision and the probe's, by which what is shown is known
    /// to be new.
    pub fn shown(&self) -> (u64, u64) {
        let bodies = self.all_of(&self.probe.body);
        let revision = bodies.map(|body| body.mesh.revision()).sum();
        (revision, self.probe.changes)
    }

    /// Whether the scene has to be stepped though nothing in it changed. The
    /// editor steps a scene only when it changes, and tiles are built, and
    /// paths looked for, a while after.
    pub fn needs_steps(&self) -> bool {
        let probe = &self.probe;
        let unseen = if probe.on {
            probe.drawn != Some(self.shown())
        } else {
            probe.drawn.is_some()
        };
        unseen
            || probe.building
            || probe.waiting > 0
            || probe.released
            || probe.wake.is_some_and(|at| at <= Instant::now())
            || self.is_settling()
    }

    /// Once a frame: look for the way again when an end or the ground
    /// changed, and hand over a drag that ended.
    pub(crate) fn try_again(&mut self) {
        if std::mem::take(&mut self.probe.released) && self.probe.tool != Tool::TestPath {
            self.probe.finished = self.probe.drag.take().map(|drag| (self.probe.tool, drag));
            self.probe.changes += 1;
        }
        if !self.probe.on {
            return;
        }
        if self.probe.tried == Some(self.shown()) {
            return;
        }
        let route = match (self.probe.from, self.probe.to) {
            (Some(from), Some(to)) => Some(self.route(&self.probe.body, from, to)),
            _ => None,
        };
        // The lines were drawn before this step, without the new route.
        if route.is_some() || self.probe.route.is_some() {
            self.probe.changes += 1;
        }
        self.probe.route = route;
        self.probe.tried = Some(self.shown());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn over_a_floor() -> Probe {
        let corners = [(-50.0, -50.0), (50.0, -50.0), (50.0, 50.0), (-50.0, 50.0)];
        let floor = Solid {
            origin: DVec3::ZERO,
            vertices: corners.map(|(x, z)| Vec3::new(x, 0.0, z)).to_vec(),
            triangles: vec![[0, 2, 1], [0, 3, 2]],
            filled: false,
        };
        let (low, high) = floor.bounds().unwrap();
        Probe {
            on: true,
            solids: vec![(None, Arc::new(floor), low, high)],
            ..Probe::default()
        }
    }

    fn at(probe: &mut Probe, x: f64, start: bool) {
        let eye = DVec3::new(0.0, 10.0, 0.0);
        let way = (DVec3::new(x, 0.0, 1.0) - eye).normalize();
        let hit = probe.hit(None, eye, way).unwrap();
        probe.point(eye, eye + way * hit, start);
    }

    #[test]
    fn a_drag_goes_from_a_to_b_and_either_end_can_be_moved() {
        let x = |end: Option<DVec3>| end.map(|end| end.x.round());
        let mut probe = over_a_floor();
        at(&mut probe, -5.0, true);
        assert_eq!((x(probe.from), x(probe.to)), (Some(-5.0), None));
        at(&mut probe, 6.0, false);
        assert_eq!((x(probe.from), x(probe.to)), (Some(-5.0), Some(6.0)));
        // Take hold of A.
        at(&mut probe, -5.0, true);
        at(&mut probe, -8.0, false);
        assert_eq!((x(probe.from), x(probe.to)), (Some(-8.0), Some(6.0)));
        // Elsewhere: a new path; two clicks do as well as a drag.
        at(&mut probe, 0.0, true);
        at(&mut probe, 3.0, true);
        assert_eq!((x(probe.from), x(probe.to)), (Some(0.0), Some(3.0)));
        // The sky is nowhere.
        assert!(probe.hit(None, DVec3::Y, DVec3::Y).is_none());
    }
}
