//! The NPC plugin's contract (`pulsar.npcs.movement`): moving an NPC in
//! another way than walking, by the plugin that owns its body.
//!
//! The NPC plugin decides where to (a behavior, a script) and finds the way;
//! the owner of a body steers it there and says whether it got there. A
//! behavior sees no difference: the same Move To, Follow and Patrol, the same
//! statuses and events.
//!
//! ```ignore
//! // From the owner of the bodies, on an entity of its own, while it has any:
//! world.insert(mine, MoverHere(driver.clone()));
//! ```
//!
//! A mover is found in the `World` ([`movers`]), as physics' body drivers are:
//! this crate holds no registry. Removing the component, or its entity, ends
//! it. An object nobody claims walks.

use std::sync::Arc;

use glam::DVec3;
use pulsar_scenedb::{Entity, World};

/// Moves the objects that have a body of its kind. Called once a frame, on the
/// game thread.
pub trait Mover: Send + Sync {
    /// Adds the objects it moves. An NPC on one of them does not walk.
    fn bodies(&self, world: &World, out: &mut Vec<Body>);

    /// Every NPC of its bodies that is on its way, each to be steered for one
    /// frame; adds what became of each to `out`, in the same order.
    ///
    /// Called every frame, with no orders too: a body that had one the frame
    /// before and has none now is brought to a stop and let be. That covers an
    /// NPC that arrived, was told to stop, or is gone.
    fn drive(&self, world: &mut World, orders: &[Order], out: &mut Vec<Progress>);
}

/// Where a mover is found.
pub struct MoverHere(pub Arc<dyn Mover>);

/// Every mover of the level.
pub fn movers(world: &World) -> Vec<Arc<dyn Mover>> {
    let all = world.query::<&MoverHere>();
    all.map(|(_, here)| here.0.clone()).collect()
}

/// An object a mover moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    pub object: Entity,
    /// How far the body reaches from its object's origin, metres: a point of
    /// the way this near is passed.
    pub reach: f32,
}

/// Where one body is to go, this frame. Places are in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Order {
    pub object: Entity,
    /// Where the NPC was sent.
    pub goal: DVec3,
    /// Head here now: the next point of the way.
    pub next: DVec3,
    /// And here after it, to slow for the bend; `next` again at the end.
    pub then: DVec3,
    /// Metres of the way that are left, seen from above; for a way through open
    /// space, as long as it is.
    pub left: f64,
    /// Metres per second to go at, where the body can.
    pub speed: f32,
    /// How near counts as there, metres. A body that cannot stop so exactly
    /// takes what it can.
    pub stop_within: f32,
    /// How long the frame is.
    pub seconds: f32,
}

/// What became of an order.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// On its way, or not ready to set off yet.
    Moving,
    /// At the end of the way.
    Arrived,
    /// It cannot get there; why, for whoever made the level.
    Failed(String),
}
