//! Cutting a tile's open space into boxes, large ones first.

use super::tile::{HIGHEST, LOWEST, Run, SIDE};

/// Most boxes that a tile is cut into: their numbers are small. What is left is
/// closed to searches, not to a body that is there.
const MOST: usize = u16::MAX as usize;

/// Heights that differ by less than this share of how high the space over them
/// is are as good as one: a search needs no box for each stone in a field.
const FINE: i32 = 8;
/// And by no more than so many rises.
const COARSEST: i32 = 8;

/// A box of open space: columns along x and z, rises along y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OpenBox {
    /// x, y, z.
    pub low: [i32; 3],
    pub high: [i32; 3],
}

impl OpenBox {
    /// Whether it goes through a column.
    pub fn holds(&self, column: usize) -> bool {
        let (x, z) = ((column % SIDE) as i32, (column / SIDE) as i32);
        (self.low[0]..self.high[0]).contains(&x) && (self.low[2]..self.high[2]).contains(&z)
    }

    /// From where to where it is along a side of the tile, if it is at it.
    pub fn along(&self, side: usize) -> Option<[i32; 2]> {
        let (axis, across) = if side < 2 { (0, 2) } else { (2, 0) };
        let is_at = match side % 2 {
            0 => self.low[axis] == 0,
            _ => self.high[axis] == SIDE as i32,
        };
        is_at.then_some([self.low[across], self.high[across]])
    }

    /// The columns it goes through.
    pub fn columns(&self) -> impl Iterator<Item = usize> + use<> {
        let (low, high) = (self.low, self.high);
        (low[2]..high[2]).flat_map(move |z| (low[0]..high[0]).map(move |x| column(x, z)))
    }

    /// The columns of the tile beside it.
    pub fn around(&self) -> impl Iterator<Item = usize> + use<> {
        let (low, high) = (self.low, self.high);
        let is_in = |at: i32| (0..SIDE as i32).contains(&at);
        let along_z = [low[0] - 1, high[0]].into_iter().filter(move |&x| is_in(x));
        let along_x = [low[2] - 1, high[2]].into_iter().filter(move |&z| is_in(z));
        let along_z = along_z.flat_map(move |x| (low[2]..high[2]).map(move |z| column(x, z)));
        let along_x = along_x.flat_map(move |z| (low[0]..high[0]).map(move |x| column(x, z)));
        along_z.chain(along_x)
    }
}

fn column(x: i32, z: i32) -> usize {
    z as usize * SIDE + x as usize
}

/// The boxes of the space that is open in each column.
pub(super) fn cut(open: &[Vec<Run>]) -> Vec<OpenBox> {
    let coarse = |runs: &Vec<Run>| {
        let runs = runs.iter().map(|&run| coarser(run));
        runs.filter(|run| run[0] < run[1]).collect()
    };
    let mut cut = Cut {
        runs: open.iter().map(coarse).collect(),
        boxes: Vec::new(),
    };
    let all = SIDE as i32;
    cut.part([0, LOWEST, 0], [all, HIGHEST, all]);
    merge(&mut cut.boxes);
    cut.boxes.truncate(MOST);
    cut.boxes
}

/// A bit less of a run, where that spares boxes.
fn coarser([low, high]: Run) -> Run {
    let step = ((high - low) / FINE).clamp(1, COARSEST);
    let step = 1 << step.ilog2();
    let up = |at: i32| (at + step - 1).div_euclid(step) * step;
    let down = |at: i32| at.div_euclid(step) * step;
    [
        if low == LOWEST { low } else { up(low) },
        if high == HIGHEST { high } else { down(high) },
    ]
}

struct Cut {
    runs: Vec<Vec<Run>>,
    boxes: Vec<OpenBox>,
}

impl Cut {
    /// Cut what is open between two corners.
    fn part(&mut self, mut low: [i32; 3], mut high: [i32; 3]) {
        // What is open in all its columns, from above and from below.
        let (mut roof, mut floor) = (low[1], high[1]);
        let mut any = false;
        for z in low[2]..high[2] {
            for x in low[0]..high[0] {
                let runs = &self.runs[column(x, z)];
                let within = |run: &&Run| run[0] < high[1] && run[1] > low[1];
                any |= runs.iter().any(|run| within(&run));
                let top = runs.iter().rev().find(within);
                let top = top.filter(|run| run[1] >= high[1]);
                roof = roof.max(top.map_or(high[1], |run| run[0]));
                let bottom = runs.iter().find(within);
                let bottom = bottom.filter(|run| run[0] <= low[1]);
                floor = floor.min(bottom.map_or(low[1], |run| run[1]));
            }
        }
        if !any {
            return;
        }
        if roof < high[1] {
            let bottom = [low[0], roof, low[2]];
            self.boxes.push(OpenBox { low: bottom, high });
            high[1] = roof;
        }
        if floor.min(high[1]) > low[1] {
            let top = [high[0], floor.min(high[1]), high[2]];
            self.boxes.push(OpenBox { low, high: top });
            low[1] = top[1];
        }
        if low[1] >= high[1] {
            return;
        }
        let size = [high[0] - low[0], high[2] - low[2]];
        if size == [1, 1] {
            let runs = std::mem::take(&mut self.runs[column(low[0], low[2])]);
            for run in &runs {
                let (from, to) = (run[0].max(low[1]), run[1].min(high[1]));
                if from < to {
                    self.boxes.push(OpenBox {
                        low: [low[0], from, low[2]],
                        high: [high[0], to, high[2]],
                    });
                }
            }
            self.runs[column(low[0], low[2])] = runs;
            return;
        }
        let axis = if size[0] >= size[1] { 0 } else { 2 };
        let middle = self.middle(axis, low, high);
        let (mut end, mut start) = (high, low);
        (end[axis], start[axis]) = (middle, middle);
        self.part(low, end);
        self.part(start, high);
    }

    /// Where to cut across `axis`: where most changes from one column to the
    /// next, and near the middle.
    fn middle(&self, axis: usize, low: [i32; 3], high: [i32; 3]) -> i32 {
        let across = 2 - axis;
        let ground = |at: i32, other: i32| {
            let (x, z) = if axis == 0 { (at, other) } else { (other, at) };
            let runs = &self.runs[column(x, z)];
            let top = runs
                .iter()
                .rev()
                .find(|run| run[0] < high[1] && run[1] > low[1]);
            top.map_or(high[1], |run| run[0].max(low[1]))
        };
        let size = high[axis] - low[axis];
        let value = |at: i32| {
            let others = low[across]..high[across];
            let step = others.map(|other| {
                let step = ground(at, other).abs_diff(ground(at - 1, other));
                i64::from(step.min(64))
            });
            let from_middle = i64::from((2 * (at - low[axis]) - size).abs());
            (1 + step.sum::<i64>()) * (i64::from(size) * 2 - from_middle)
        };
        let best = (low[axis] + 1..high[axis]).max_by_key(|&at| value(at));
        best.unwrap_or(low[axis] + size / 2)
    }
}

/// Make one of those that are one box together.
fn merge(boxes: &mut Vec<OpenBox>) {
    loop {
        let before = boxes.len();
        for axis in 0..3 {
            let others = [(axis + 1) % 3, (axis + 2) % 3];
            let key = |it: &OpenBox| {
                let [a, b] = others;
                ([it.low[a], it.high[a], it.low[b], it.high[b]], it.low[axis])
            };
            boxes.sort_unstable_by_key(key);
            boxes.dedup_by(|next, it| {
                let is_one = key(next).0 == key(it).0 && it.high[axis] == next.low[axis];
                if is_one {
                    it.high[axis] = next.high[axis];
                }
                is_one
            });
        }
        if boxes.len() == before {
            return;
        }
    }
}
