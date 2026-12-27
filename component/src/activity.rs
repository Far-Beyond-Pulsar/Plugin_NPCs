//! Spots an author places for NPCs to use: a bench, a post, a piece of cover.
//! Only as many use one at once as it holds.

use engine_class_derive::{engine_class, world_component};
use glam::DVec3;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scenedb::{Entity, World};

use crate::claims::{self, What};
use crate::senses;

pub const ACTIVITY_SPOT_CLASS_NAME: &str = "ActivitySpotComponent";

/// A place to sit, stand guard or take cover. Its object's forward is the way
/// whoever uses it faces.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct ActivitySpotComponent {
    /// What it is for: `bench`, `post`, `cover`. A card asks for one by this.
    #[property]
    pub kind: String,
    /// How many use it at once.
    #[property(min = 1.0, max = 64.0, step = 1.0)]
    pub holds: u32,
}

impl Default for ActivitySpotComponent {
    fn default() -> Self {
        Self {
            kind: String::new(),
            holds: 1,
        }
    }
}

#[world_component]
impl ActivitySpotComponent {}

impl ActivitySpotComponent {
    /// Whether one who asks for `kind` may use it; an empty `kind` is any.
    pub fn is_a(&self, kind: &str) -> bool {
        let kind = kind.trim();
        kind.is_empty() || self.kind.trim().eq_ignore_ascii_case(kind)
    }
}

fn key(spot: Entity) -> claims::Key {
    (What::Spot, spot.bits())
}

/// Where a spot is, and which way it faces.
pub fn place(world: &World, spot: Entity) -> Option<(DVec3, DVec3)> {
    let found = attachments::enabled_components_of::<ActivitySpotComponent>(world, spot);
    found.first()?;
    let matrix = world_matrix_of(world, spot)?;
    Some((matrix.w_axis.truncate(), -matrix.z_axis.truncate()))
}

/// Claim for `npc` the nearest free spot of `kind` within `range` metres.
pub fn take(world: &mut World, npc: Entity, kind: &str, range: f64) -> Result<Entity, String> {
    let here = senses::place(world, npc).ok_or("the NPC is not in the level")?;
    let mut free: Vec<(f64, Entity, usize)> =
        attachments::enabled_components::<ActivitySpotComponent>(world)
            .filter(|(_, _, spot)| spot.is_a(kind))
            .filter_map(|(_, object, spot)| {
                let room = spot.holds.max(1) as usize;
                let away = senses::place(world, object)?.distance(here);
                let is_free = claims::held_by_others(world, key(object), npc) < room;
                (away <= range && is_free).then_some((away, object, room))
            })
            .collect();
    free.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, spot, room) in free {
        if claims::claim(world, npc, key(spot), room) {
            return Ok(spot);
        }
    }
    Err("there is no free spot near".into())
}

/// Give up the spot `npc` holds.
pub fn leave(world: &mut World, npc: Entity) {
    claims::release(world, npc, What::Spot);
}
