//! Navigation: where a body can walk, and how it gets from here to there.
//!
//! - [`body`]: who walks, and the grid their tiles are built on;
//! - [`ball`]: ground that goes all the way round a planet;
//! - [`build`]: solid triangles into a [`tile::Tile`], one tile at a time;
//! - [`columns`]: ground that is told in columns, for `build` too;
//! - [`mesh`]: the tiles that are loaded, joined at their borders;
//! - `packed`: many short lists in one piece of memory;
//! - `islands`: which of them hang together;
//! - [`path`]: searches across them;
//! - `ways`: what searches to the same goal share;
//! - [`walk`]: moving along them, and following a path;
//! - [`follow`]: the points of a way that something else steers along;
//! - [`water`]: ground for those who swim, at the surface of what is too
//!   deep to stand in;
//! - [`current`]: swimming where that flows;
//! - [`open`]: the same for a body that flies or swims, without a mesh;
//! - [`avoid`]: keeping out of each other's way;
//! - [`steer`]: the same in a tight crowd, learned;
//! - [`crowd`]: which of the two steers whom, among those near;
//! - [`squares`]: who is near whom;
//! - [`sight`]: what the ground hides;
//! - [`file`]: the `.navmesh` a level ships with.
//!
//! Positions are world metres in `f64`, +Y up; around a planet they are as
//! [`ball`] has them. A tile keeps its own in cells,
//! so a tile a thousand kilometres out is as exact as one at the origin.

pub mod avoid;
pub mod ball;
pub mod body;
pub mod build;
pub mod columns;
pub mod crowd;
pub mod current;
pub mod file;
pub mod follow;
mod islands;
pub mod mesh;
pub mod open;
mod packed;
pub mod path;
pub mod sight;
pub mod squares;
pub mod steer;
pub mod tile;
pub mod walk;
pub mod water;
mod ways;

pub use ball::Ball;
pub use body::{Body, Grid};
pub use columns::Columns;
pub use mesh::{Navmesh, Place};
pub use path::{Path, PathProblem, Search};
pub use tile::{Tile, TileKey};
pub use ways::Ways;
