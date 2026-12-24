//! Things by where they are, in a grid of squares: who is near whom.
//!
//! The grid has no edges: squares share buckets, and those of a row lie next
//! to each other.

use glam::DVec2;

/// A thing in the grid.
#[derive(Clone, Copy, Debug, Default)]
pub struct Held<T> {
    pub at: DVec2,
    row: i32,
    /// Which one it is, in the order they were given.
    pub who: u32,
    pub what: T,
}

/// `SIDE` is how wide a square is, metres.
#[derive(Clone, Debug)]
pub struct Squares<T, const SIDE: u32> {
    /// Those in each bucket, one bucket after the other.
    held: Vec<Held<T>>,
    starts: Vec<u32>,
}

impl<T, const SIDE: u32> Default for Squares<T, SIDE> {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            starts: vec![0; 2],
        }
    }
}

impl<T: Copy + Default, const SIDE: u32> Squares<T, SIDE> {
    pub fn new(all: &[(DVec2, T)]) -> Self {
        let buckets = (all.len() * 2).next_power_of_two().max(64);
        let mut squares = Self {
            held: vec![Held::default(); all.len()],
            starts: vec![0; buckets + 1],
        };
        let of: Vec<usize> = (all.iter())
            .map(|(at, _)| squares.bucket(square::<SIDE>(at.x), square::<SIDE>(at.y)))
            .collect();
        for &bucket in &of {
            squares.starts[bucket] += 1;
        }
        let mut before = 0;
        for start in &mut squares.starts {
            before += *start;
            *start = before;
        }
        // From the last back, each bucket fills down to its start.
        for (who, bucket) in of.into_iter().enumerate().rev() {
            squares.starts[bucket] -= 1;
            let (at, what) = all[who];
            squares.held[squares.starts[bucket] as usize] = Held {
                at,
                row: square::<SIDE>(at.y),
                who: who as u32,
                what,
            };
        }
        squares
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    fn bucket(&self, x: i32, row: i32) -> usize {
        let mixed = (row as u32).wrapping_mul(0x9E37_79B1);
        (mixed ^ (mixed >> 15)).wrapping_add(x as u32) as usize & (self.starts.len() - 2)
    }

    /// Those less than `far` from `at`, and how far they are, squared. `add`
    /// may bring that nearer: it gives back how far, squared, is still near
    /// enough.
    pub fn near(&self, at: DVec2, far: f64, mut add: impl FnMut(&Held<T>, f64) -> f64) {
        let mut most = far * far;
        let buckets = self.starts.len() - 1;
        let side = f64::from(SIDE);
        // To look at all of them is less than to look through the squares.
        if far * far * 4.0 >= side * side * self.held.len().max(64) as f64 {
            for held in &self.held {
                let away = held.at.distance_squared(at);
                if away < most {
                    most = most.min(add(held, away));
                }
            }
            return;
        }
        let middle = square::<SIDE>(at.y);
        // The nearest rows first: they leave less to look for in the others.
        let last = (far / side) as i32 + 1;
        for row in std::iter::once(0).chain((1..=last).flat_map(|row| [row, -row])) {
            let row = middle.wrapping_add(row);
            let edge = f64::from(row) * side;
            let aside = at.y - at.y.clamp(edge, edge + side);
            let left = most - aside * aside;
            if left <= 0.0 {
                continue;
            }
            let (from, to) = (
                square::<SIDE>(at.x - left.sqrt()),
                square::<SIDE>(at.x + left.sqrt()),
            );
            let first = self.bucket(from, row);
            let end = first + (to.wrapping_sub(from) as usize + 1).min(buckets);
            // Round the end of the table.
            for (first, end) in [(first, end.min(buckets)), (0, end.saturating_sub(buckets))] {
                let held = self.starts[first] as usize..self.starts[end] as usize;
                for other in &self.held[held] {
                    let away = other.at.distance_squared(at);
                    // Buckets hold other rows too.
                    if away < most && other.row == row {
                        most = most.min(add(other, away));
                    }
                }
            }
        }
    }
}

fn square<const SIDE: u32>(at: f64) -> i32 {
    let side = f64::from(SIDE);
    // `floor` is a call where the processor is not known to have it.
    let near = (at / side) as i32;
    near - i32::from(f64::from(near) * side > at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn those_near_are_those_a_slow_look_finds() {
        let mut state = 5u64;
        let mut any = || {
            state = state.wrapping_mul(6_364_136_223_846_793_005) + 1;
            (state >> 33) as f64 / f64::from(1u32 << 31)
        };
        for (count, side) in [(3, 20.0), (400, 60.0), (3000, 300.0)] {
            let all: Vec<(DVec2, u32)> = (0..count)
                .map(|n| (DVec2::new(any() - 0.5, any() - 0.5) * side, n))
                .collect();
            let squares = Squares::<u32, 4>::new(&all);
            for _ in 0..200 {
                let at = DVec2::new(any() - 0.5, any() - 0.5) * side;
                let far = any() * any() * side;
                let mut found = Vec::new();
                squares.near(at, far, |held, away| {
                    assert_eq!((held.at, held.what), all[held.who as usize]);
                    assert_eq!(away, held.at.distance_squared(at));
                    found.push(held.who);
                    f64::INFINITY
                });
                found.sort_unstable();
                let slow = |who: &u32| all[*who as usize].0.distance_squared(at) < far * far;
                let slow: Vec<u32> = (0..count).filter(slow).collect();
                assert_eq!(found, slow, "{far} m from {at}");
            }
        }
    }
}
