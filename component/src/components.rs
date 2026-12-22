//! What a level's author places.

use engine_class_derive::{engine_class, world_component};
use pulsar_reflection::Reflectable;
use serde::{Deserialize, Serialize};

pub const NAVMESH_CLASS_NAME: &str = "NavmeshComponent";
pub const NAV_AREA_CLASS_NAME: &str = "NavAreaComponent";
pub const NAV_LINK_CLASS_NAME: &str = "NavLinkComponent";

pulsar_world_registry::asset_path_type! {
    /// The built tiles of a navmesh, project-relative. A path to an asset, so
    /// that a packaged game has the file: the packager follows properties whose
    /// names end in `_asset`.
    pub NavmeshPath, empty = "Not saved yet", extensions = ["navmesh"]
}

/// Makes a box of the level walkable, around its object. The editor builds it
/// from the colliders inside and keeps it up to date.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavmeshComponent {
    /// Metres along X, Y and Z. The box does not turn with its object.
    #[property(min = 0.0, max = 1000000.0, step = 0.5)]
    pub size: [f32; 3],
    /// Who it is built for: names from the project's navigation types,
    /// separated by commas. Empty: everyone.
    #[property]
    pub bodies: String,
    /// 2 follows walls and gaps twice as closely, for about four times the
    /// building and memory.
    #[property(min = 0.25, max = 4.0, step = 0.25)]
    pub detail: f32,
    /// The built tiles, relative to the project. The editor names and writes
    /// the file when the level is saved.
    #[property]
    pub tiles_asset: NavmeshPath,
}

impl Default for NavmeshComponent {
    fn default() -> Self {
        Self {
            size: [50.0, 10.0, 50.0],
            bodies: String::new(),
            detail: 1.0,
            tiles_asset: NavmeshPath::default(),
        }
    }
}

#[world_component]
impl NavmeshComponent {}

impl NavmeshComponent {
    pub fn is_for(&self, body: &str) -> bool {
        self.bodies.trim().is_empty()
            || self
                .bodies
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case(body))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Reflectable)]
pub enum NavAreaShape {
    #[default]
    Box,
    /// Upright; as wide as `size` along X.
    Cylinder,
}

/// Blocks part of the navmesh, or says what kind of ground it is. It follows
/// its object, so a door or a crate that moves blocks where it stands.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavAreaComponent {
    #[property]
    pub shape: NavAreaShape,
    /// Metres along X, Y and Z, before its object's scale.
    #[property(min = 0.0, max = 100000.0, step = 0.1)]
    pub size: [f32; 3],
    /// Nobody walks through it.
    #[property]
    pub blocks: bool,
    /// The ground inside when it does not block: a name from the project's
    /// navigation types.
    #[property]
    pub ground: String,
}

impl Default for NavAreaComponent {
    fn default() -> Self {
        Self {
            shape: NavAreaShape::Box,
            size: [2.0, 2.0, 2.0],
            blocks: true,
            ground: String::new(),
        }
    }
}

#[world_component]
impl NavAreaComponent {}

/// A way across a gap that walking cannot take: a jump, a ladder, a door.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavLinkComponent {
    /// Where it starts, in its object's space.
    #[property]
    pub from: [f32; 3],
    /// Where it ends, in its object's space.
    #[property]
    pub to: [f32; 3],
    #[property]
    pub both_ways: bool,
    /// How much walking it is worth, metres: a high cost makes it a last
    /// resort.
    #[property(min = 0.0, max = 10000.0, step = 0.5)]
    pub cost: f32,
}

impl Default for NavLinkComponent {
    fn default() -> Self {
        Self {
            from: [0.0; 3],
            to: [0.0, 0.0, 3.0],
            both_ways: true,
            cost: 3.0,
        }
    }
}

#[world_component]
impl NavLinkComponent {}
