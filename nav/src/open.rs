//! Open space: where a body that flies or swims can be, and how it gets from
//! here to there. Walking has the navmesh.
//!
//! A tile is a square of columns, 64 a side, from as far down to as far up as
//! anything goes. Of each it knows between which heights the middle of the body
//! fits ([`tile`]): what is solid was made wider by the body first, so a body is
//! a point from then on. That open space is cut into boxes ([`boxes`]), as large
//! as they come: the sky over a tile is one, the air between two trees some
//! small ones. A search ([`search`]) goes from box to box, so what is empty costs
//! nothing, however large it is, and the way it finds is pulled straight by lines
//! through the columns, which are exact ([`space`]).
//!
//! A tile that is not there yet counts as open. The way says which those are, so
//! whoever asked has them built and looks again.

mod boxes;
mod flock;
mod raster;
mod search;
mod space;
mod tile;

pub use flock::{Flock, Flyer};
pub use search::{Flight, NoFlight};
pub use space::OpenSpace;
pub use tile::{Depths, OpenTile};

use crate::body::Grid;

/// Metres of a column's side, for the smallest and the largest bodies.
const CELLS: [f32; 2] = [0.25, 4.0];

/// The columns for a body `radius` wide to each side and `height` high, whose
/// place is its middle: in the level, or all the way round a ball so wide.
pub fn grid(radius: f32, height: f32, ball: Option<f64>) -> Grid {
    let cell = radius.clamp(CELLS[0], CELLS[1]);
    let rise = cell * 0.5;
    let up = |metres: f32, size: f32| (metres / size - 1e-3).ceil().clamp(1.0, 1000.0) as u16;
    let flat = Grid {
        cell,
        rise,
        radius: up(radius, cell),
        height: up(height, rise),
        step: 0,
        ball: None,
    };
    ball.map_or(flat, |ball| flat.bent(radius, ball))
}
