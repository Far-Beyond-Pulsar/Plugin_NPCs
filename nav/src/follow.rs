//! A way that something else steers along ([`Way`]): which point is next, and
//! how much is left. Who walks has [`crate::walk`], which keeps it on the
//! navmesh besides.

use glam::DVec3;

/// The points of a way, from where it started to where it leads.
#[derive(Clone, Debug)]
pub struct Way {
    points: Vec<DVec3>,
    next: usize,
}

/// What is next on a way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub next: DVec3,
    /// The point after `next`; `next` again at the end.
    pub then: DVec3,
    /// Metres to the end, seen from above.
    pub left: f64,
}

/// `offset` without what is up or down of it.
fn level(offset: DVec3, up: DVec3) -> DVec3 {
    offset - up * offset.dot(up)
}

impl Way {
    /// `None` without a point.
    pub fn new(points: Vec<DVec3>) -> Option<Self> {
        (!points.is_empty()).then_some(Self { points, next: 0 })
    }

    /// Where it leads.
    pub fn end(&self) -> DVec3 {
        self.points[self.points.len() - 1]
    }

    /// The points still to come.
    pub fn ahead(&self) -> &[DVec3] {
        &self.points[self.next..]
    }

    /// The next point is behind: go on to the one after it, if there is one.
    pub fn pass(&mut self) {
        self.next = (self.next + 1).min(self.points.len() - 1);
    }

    /// What is next from `at`, where a point within `near` metres is passed,
    /// and one that is behind, seen along the way, when it is not far off.
    /// The last point stays next. Without any `up` how high things are counts
    /// as much as how far off.
    pub fn advance(&mut self, at: DVec3, near: f64, up: DVec3) -> Aim {
        while self.next + 1 < self.points.len() {
            let point = self.points[self.next];
            let to = level(point - at, up);
            let is_behind = self.next > 0
                && to.length() < near * 3.0
                && to.dot(level(point - self.points[self.next - 1], up)) <= 0.0;
            if to.length() > near && !is_behind {
                break;
            }
            self.next += 1;
        }
        let ahead = &self.points[self.next..];
        let rest: f64 = ahead
            .windows(2)
            .map(|pair| level(pair[1] - pair[0], up).length())
            .sum();
        Aim {
            next: ahead[0],
            then: ahead.get(1).copied().unwrap_or(ahead[0]),
            left: level(ahead[0] - at, up).length() + rest,
        }
    }

    /// How far `at` is from the stretch that is being gone along.
    pub fn aside(&self, at: DVec3, up: DVec3) -> f64 {
        let to = self.points[self.next];
        let from = self.points[self.next.saturating_sub(1)];
        let along = level(to - from, up);
        let off = level(at - from, up);
        let length = along.length_squared();
        let share = if length > 0.0 {
            (off.dot(along) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (off - along * share).length()
    }
}
