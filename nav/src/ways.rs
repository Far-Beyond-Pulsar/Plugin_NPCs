//! Ways many share: whoever goes where others go joins their way where it
//! meets it, instead of looking all the way to the goal again.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use glam::DVec3;

use crate::mesh::PolygonId;
use crate::path::{Opening, Quick, Search};

/// The ways found to one goal so far.
#[derive(Default)]
pub struct Ways(HashMap<PolygonId, Onward, BuildHasherDefault<Quick>>);

/// How the way goes on from a polygon.
#[derive(Clone, Copy)]
pub(crate) struct Onward {
    /// Where it enters, and what is left from there.
    pub at: DVec3,
    pub left: f64,
    out: Opening,
    next: PolygonId,
}

impl Ways {
    /// Remember the way `search` found to its goal.
    pub fn add(&mut self, search: &Search) {
        let Some((mut next, end)) = search.end(self) else {
            return;
        };
        // From the goal back, so what is remembered always leads there.
        while let Some((out, at, left)) = search.before(next, end) {
            let onward = Onward {
                at,
                left,
                out,
                next,
            };
            next = out.0;
            self.0.entry(next).or_insert(onward);
        }
    }

    pub(crate) fn from(&self, polygon: PolygonId) -> Option<&Onward> {
        self.0.get(&polygon)
    }

    /// The openings from `polygon` to the goal.
    pub(crate) fn openings(&self, polygon: PolygonId) -> impl Iterator<Item = Opening> + '_ {
        let on = std::iter::successors(self.from(polygon), |onward| self.from(onward.next));
        on.map(|onward| onward.out)
    }
}
