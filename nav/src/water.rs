//! Water in a navmesh: where it is too deep to stand in, the ground of those
//! who swim is as far under its surface as they float.
//!
//! That is where the last of the bed is that they can stand on, so a shore
//! needs no link: one way leads down it, over the water and up the other side,
//! and everything that is said of ground holds there. Only the kind of ground
//! ([`crate::tile::SWUM`]) tells that it is swum.

use glam::DVec3;
use rerecast::{AreaType, Heightfield, Span};

use crate::body::Grid;
use crate::build::SWUM_AREA;
use crate::open::Depths;

/// A body stands in water up to this share of its height, and swims with as
/// much of it under the surface: up to its chest. The controller of a character
/// does the same.
pub const FLOATS: f64 = 0.7;

/// The water in and around a tile, for a body that does not walk on its bed.
#[derive(Clone, Copy)]
pub struct Water<'a> {
    pub depths: Depths<'a>,
    /// How high its surfaces are on the grid's map: where nothing at all is
    /// solid, water is looked for at these.
    pub levels: &'a [f64],
    /// Whether the body swims. If not it stays where it can stand.
    pub is_swum: bool,
}

/// Heights a sampled depth may be off by, metres.
const HAIR: f64 = 0.01;

impl Water<'_> {
    /// How far under a surface the feet of one who swims are.
    pub fn deep(grid: &Grid) -> f64 {
        f64::from(grid.height) * f64::from(grid.rise) * FLOATS
    }

    /// Change `field`, whose lowest corner is at `low` on the map, to what
    /// can be walked and swum. Everything solid is in it.
    pub(crate) fn fill(&self, grid: &Grid, low: DVec3, field: &mut Heightfield) {
        let rise = f64::from(grid.rise);
        let deep = Self::deep(grid);
        let width = usize::from(field.width);
        let middle = |column: usize, height: f64| {
            let aside = DVec3::new(
                (column % width) as f64 + 0.5,
                0.0,
                (column / width) as f64 + 0.5,
            );
            let aside = aside * f64::from(grid.cell);
            grid.to_space(low + aside.with_y(height))
        };
        let (mut tops, mut points) = (Vec::new(), Vec::new());
        let mut levels: Vec<f64> = self
            .levels
            .iter()
            .map(|level| level - low.y - deep)
            .collect();
        levels.retain(|&feet| feet >= rise && self.is_swum);
        levels.sort_unstable_by(|a, b| b.total_cmp(a));
        let mut bare = Vec::new();
        for column in 0..field.spans.len() {
            let mut next = field.spans[column];
            if next.is_none() && !levels.is_empty() {
                bare.push(column);
            }
            while let Some(key) = next {
                let span = field.span(key);
                tops.push(key);
                // Over the bed: a basin may end on it.
                points.push(middle(column, f64::from(span.max) * rise + rise));
                next = span.next;
            }
        }
        let mut wet = vec![None; points.len()];
        (self.depths)(&points, &mut wet);
        for (&key, depth) in tops.iter().zip(&wet) {
            let Some(under) = depth
                .map(|depth| depth + rise - deep)
                .filter(|&under| under > HAIR)
            else {
                continue;
            };
            let next = field.span(key).next.map(|next| field.span(next).min);
            let span = field.span_mut(key);
            let feet = u32::from(span.max) + (under / rise).round() as u32;
            let has_room = next.is_none_or(|next| feet + u32::from(grid.height) <= next.into());
            match u16::try_from(feet) {
                Ok(feet) if has_room && self.is_swum => {
                    (span.max, span.area) = (feet, SWUM_AREA);
                }
                // Too deep, and no air over it.
                _ => span.area = AreaType::NOT_WALKABLE,
            }
        }
        // Water with nothing under it.
        for feet in levels {
            points.clear();
            points.extend(bare.iter().map(|&column| middle(column, feet)));
            wet.clear();
            wet.resize(points.len(), None);
            (self.depths)(&points, &mut wet);
            let mut wet = wet.iter();
            bare.retain(|&column| {
                let depth = wet.next().copied().flatten();
                let is_wet = depth.is_some_and(|depth| (depth - deep).abs() < HAIR);
                if is_wet {
                    let max = (feet / rise).round().min(u16::MAX.into()) as u16;
                    let span = field.allocated_spans.insert(Span {
                        min: 0,
                        max,
                        area: SWUM_AREA,
                        next: None,
                    });
                    field.spans[column] = Some(span);
                }
                !is_wet
            });
        }
    }
}
