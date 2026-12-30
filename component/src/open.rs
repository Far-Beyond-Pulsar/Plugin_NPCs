//! Open space for those who fly or swim: the tiles around them and along their
//! ways, for each body, in the level and on its planets ([`npcs_nav::open`]).
//!
//! A game builds them as they are needed ([`tiles`]), from the same colliders
//! and ground as the navmesh, and lets go of those that nobody was near for a
//! while. Nothing is saved, and a level without anyone who flies has none.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use glam::DVec3;
use npcs_nav::open::{self, OpenSpace, OpenTile};
use npcs_nav::{Body, Grid, TileKey};
use pulsar_reflection::Reflectable;
use pulsar_scenedb::Entity;
use pulsar_solids::Placement;
use serde::{Deserialize, Serialize};

use crate::navigation::Navigation;
use crate::planets::Ground;

pub(crate) mod tiles;

/// How an NPC goes from place to place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum Movement {
    /// Over the ground, on the navmesh.
    #[default]
    Walking,
    /// Through the air, over and round what is in the way. It needs no
    /// navmesh.
    Flying,
    /// The same under water, and in any other liquid.
    Swimming,
}

/// What a body is open space for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Kind {
    pub radius: f32,
    pub height: f32,
    pub swims: bool,
    /// A planet and its radius; without one, the level.
    pub planet: Option<(Entity, f64)>,
}

impl Kind {
    pub fn new(body: &Body, swims: bool, planet: Option<(Entity, f64)>) -> Self {
        Self {
            radius: body.radius,
            height: body.height,
            swims,
            planet,
        }
    }

    pub fn grid(&self) -> Grid {
        open::grid(
            self.radius,
            self.height,
            self.planet.map(|(_, radius)| radius),
        )
    }

    pub fn planet(&self) -> Option<Entity> {
        self.planet.map(|(object, _)| object)
    }
}

/// A tile that somebody is near to, or will be.
pub(crate) struct Wanted {
    /// The last look around in which it was, and how far off it was then,
    /// metres.
    pub round: u32,
    pub far: f32,
    pub state: State,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    /// Not built yet, or of what has changed since.
    Due,
    Building,
    /// The ground there is still loading: it is told when it is not.
    Loading(Instant),
    Built(Instant),
}

/// The open space of one body.
pub(crate) struct Open {
    pub kind: Kind,
    pub ground: Ground,
    pub space: OpenSpace,
    /// The tiles that changed last, the newest first.
    changes: VecDeque<TileKey>,
    /// Counts the changes, from a number of its own: no other open space ever
    /// has the same.
    pub version: u64,
    pub tiles: HashMap<TileKey, Wanted>,
}

/// Changes that are known: whoever looks after more looks at everything.
const CHANGES: usize = 512;

/// The first version of the next open space, over the bits that count changes.
static NEXT: AtomicU64 = AtomicU64::new(1);
const COUNT_BITS: u32 = 32;

impl Open {
    pub fn new(kind: Kind) -> Self {
        let grid = kind.grid();
        Self {
            ground: Ground {
                planet: None,
                at: Placement::IDENTITY,
                grid,
            },
            space: OpenSpace::new(grid),
            changes: VecDeque::new(),
            version: NEXT.fetch_add(1, Ordering::Relaxed) << COUNT_BITS,
            tiles: HashMap::new(),
            kind,
        }
    }

    pub fn insert(&mut self, key: TileKey, tile: OpenTile) {
        self.space.insert(key, Arc::new(tile));
        self.version += 1;
        self.changes.truncate(CHANGES - 1);
        self.changes.push_front(key);
    }

    /// Whether any of `tiles` changed after `version`, or that is one of another
    /// open space.
    pub fn has_changed(&self, tiles: &[TileKey], version: u64) -> bool {
        let count = self.version.checked_sub(version);
        let Some(count) = count.filter(|&count| count <= self.changes.len() as u64) else {
            return true;
        };
        let mut last = self.changes.iter().take(count as usize);
        last.any(|key| tiles.contains(key))
    }

    /// Where the middle of a body is whose object is at `at`, both in space.
    pub fn middle(&self, at: DVec3) -> DVec3 {
        at + self.ground.up(at) * self.half()
    }

    /// Where its object is when its middle is at `at`.
    pub fn foot(&self, at: DVec3) -> DVec3 {
        at - self.ground.up(at) * self.half()
    }

    pub fn half(&self) -> f64 {
        f64::from(self.kind.height) * 0.5
    }
}

/// The tiles on the way from `from` through `points`, `most` metres of it, each
/// with how far along it that is.
pub(crate) fn along(
    grid: &Grid,
    mut from: DVec3,
    points: &[DVec3],
    most: f64,
    mut tile: impl FnMut(TileKey, f64),
) {
    let step = grid.tile_size() * 0.25;
    let mut gone = 0.0;
    for &next in points {
        let leg = grid.distance(from, next);
        let steps = ((most - gone).min(leg) / step).ceil();
        for number in 1..=steps.max(0.0) as u32 {
            let share = (f64::from(number) * step / leg.max(1e-9)).min(1.0);
            let key = TileKey::at(grid, grid.to_map(grid.between(from, next, share)));
            if grid.has(key) {
                tile(key, gone + leg * share);
            }
        }
        gone += leg;
        if gone >= most {
            break;
        }
        from = next;
    }
}

impl Navigation {
    /// The project's body `name`: the first where it is empty or not there.
    pub(crate) fn body_type(&self, name: &str) -> Body {
        let name = name.trim();
        let all = &self.types.bodies;
        let own = all.iter().find(|body| body.name.eq_ignore_ascii_case(name));
        own.or(all.first())
            .map(|body| body.body())
            .unwrap_or_default()
    }

    /// The open space for `name` of what whoever is at `position` is in or
    /// over: the level or a planet.
    pub(crate) fn open_at(&self, name: &str, swims: bool, position: DVec3) -> Option<usize> {
        let kind = self.open_kind(name, swims, position);
        self.open.iter().position(|open| open.kind == kind)
    }

    pub(crate) fn open_kind(&self, name: &str, swims: bool, position: DVec3) -> Kind {
        let planet = self.planets.at(position);
        let planet = planet.map(|planet| (planet.object, planet.radius));
        Kind::new(&self.body_type(name), swims, planet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: TileKey = TileKey { x: 0, z: 0 };
    const THERE: TileKey = TileKey { x: 1, z: 0 };

    fn change(open: &mut Open, key: TileKey) {
        let tile = OpenTile::new(&open.kind.grid(), key, std::iter::empty(), None, None);
        open.insert(key, tile);
    }

    #[test]
    fn a_change_is_seen_where_it_is_and_after_too_many() {
        let mut open = Open::new(Kind::new(&Body::default(), false, None));
        change(&mut open, HERE);
        let seen = open.version;
        assert!(!open.has_changed(&[HERE], seen));
        change(&mut open, THERE);
        assert!(open.has_changed(&[THERE], seen));
        assert!(!open.has_changed(&[HERE], seen), "only its neighbour did");
        for _ in 0..CHANGES {
            change(&mut open, THERE);
        }
        assert!(open.has_changed(&[HERE], seen), "nobody knows any more");
    }

    /// One that flew and now swims has a version of the other open space, and
    /// that may have changed more often than this one, less often or as often.
    #[test]
    fn a_version_of_another_open_space_is_always_a_change() {
        let [mut sky, mut lake] =
            [false, true].map(|swims| Open::new(Kind::new(&Body::default(), swims, None)));
        for _ in 0..3 {
            change(&mut sky, HERE);
        }
        for _ in 0..6 {
            assert!(lake.has_changed(&[HERE], sky.version));
            assert!(sky.has_changed(&[HERE], lake.version));
            change(&mut lake, THERE);
        }
    }
}
