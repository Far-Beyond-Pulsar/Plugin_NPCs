//! What a level's author places.

use engine_class_derive::{engine_class, world_component};
use pulsar_reflection::Reflectable;
use pulsar_scenedb::{Entity, World};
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

/// Makes the level walkable, all of it or a box around its object. The editor
/// builds it from the colliders inside and keeps it up to date.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct NavmeshComponent {
    /// The box is as large as the level: around all that has a collider, and
    /// over terrain that has none, around each NPC. The editor sets `size` and
    /// `middle` by it.
    #[property]
    pub fits_level: bool,
    /// Metres along X, Y and Z. The box does not turn with its object.
    #[property(min = 0.0, max = 1000000.0, step = 0.5)]
    pub size: [f32; 3],
    /// Where the middle of the box is from its object, metres.
    #[property(step = 0.5)]
    pub middle: [f32; 3],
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
            fits_level: false,
            size: [50.0, 10.0, 50.0],
            middle: [0.0; 3],
            bodies: String::new(),
            detail: 1.0,
            tiles_asset: NavmeshPath::default(),
        }
    }
}

#[world_component]
impl NavmeshComponent {}

impl NavmeshComponent {
    /// One that is as large as its level.
    pub fn of_level() -> Self {
        Self {
            fits_level: true,
            ..Self::default()
        }
    }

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
    /// A montage its NPC plays while it crosses: an asset id, or the file
    /// name of one that no other has. Empty: none.
    #[property]
    pub montage_asset: String,
    /// Seconds crossing takes, as long as the montage is. 0: as long as
    /// walking the distance would.
    #[property(min = 0.0, max = 60.0, step = 0.1)]
    pub seconds: f32,
    /// An NPC waits at its start until it is opened: a door that is shut.
    #[property]
    pub shut: bool,
}

impl Default for NavLinkComponent {
    fn default() -> Self {
        Self {
            from: [0.0; 3],
            to: [0.0, 0.0, 3.0],
            both_ways: true,
            cost: 3.0,
            montage_asset: String::new(),
            seconds: 0.0,
            shut: false,
        }
    }
}

#[world_component]
impl NavLinkComponent {}

#[pulsar_scenedb::component_methods]
impl NavLinkComponent {
    /// Let those waiting at it cross: the door is open.
    #[world_method(category = "NPCs")]
    fn open_link(world: &mut World, entity: Entity) -> Result<(), String> {
        set_shut(world, entity, false)
    }

    /// Have NPCs wait at it from now on. One that is crossing goes on.
    #[world_method(category = "NPCs")]
    fn shut_link(world: &mut World, entity: Entity) -> Result<(), String> {
        set_shut(world, entity, true)
    }
}

fn set_shut(world: &mut World, instance: Entity, shut: bool) -> Result<(), String> {
    let link = world.get_mut::<NavLinkComponent>(instance);
    let mut link = link.ok_or_else(|| format!("{NAV_LINK_CLASS_NAME} is missing"))?;
    link.shut = shut;
    Ok(())
}
