//! Who walks, and the grid their tiles are built on.

use crate::ball::Ball;

/// The size and abilities of something that walks. A navmesh is built for one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Metres; how far it stays from walls.
    pub radius: f32,
    pub height: f32,
    /// The highest step it takes, metres.
    pub step: f32,
    /// The steepest slope it climbs, degrees.
    pub slope: f32,
}

impl Default for Body {
    fn default() -> Self {
        Self {
            radius: 0.45,
            height: 1.8,
            step: 0.4,
            slope: 45.0,
        }
    }
}

/// Cells along a tile's side.
pub const TILE_CELLS: u16 = 64;

/// The grid of a body's tiles. Every tile of a navmesh has the same one,
/// which is why tiles built apart fit together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// Metres along X and Z.
    pub cell: f32,
    /// Metres along Y.
    pub rise: f32,
    /// The body in cells.
    pub radius: u16,
    pub height: u16,
    pub step: u16,
    /// The ball it goes round; `None` for flat ground.
    pub ball: Option<Ball>,
}

impl Grid {
    /// `detail` 1 is normal; 2 has cells half as wide, for twice the work
    /// along each side.
    pub fn of(body: &Body, detail: f32) -> Self {
        let cell = (body.radius / 3.0 / detail.clamp(0.25, 4.0)).clamp(0.02, 1.0);
        let rise = (body.step / 4.0).clamp(0.02, cell);
        let cells =
            |metres: f32, size: f32| (metres / size - 1e-3).ceil().clamp(0.0, 1000.0) as u16;
        Self {
            cell,
            rise,
            radius: cells(body.radius, cell),
            height: cells(body.height, rise).max(3),
            step: (body.step / rise + 1e-3).floor().clamp(0.0, 1000.0) as u16,
            ball: None,
        }
    }

    /// Metres along a tile's side.
    pub fn tile_size(&self) -> f64 {
        f64::from(self.cell) * f64::from(TILE_CELLS)
    }
}
