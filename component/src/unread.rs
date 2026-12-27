//! Colliders that look solid and are no ground: physics simulates none that
//! names a mesh file, so the navmesh has nothing to read of it. The Problems
//! panel names each one.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use physics_api::collider::{Description, Kind};
use pulsar_findings::{Category, Finding, Location, Severity};
use pulsar_scene_model::Name;
use pulsar_scene_model::components::StableId;
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

/// The mesh file that `class`, a `ColliderComponent` as JSON, names, if that
/// is why it is not ground. A trigger blocks nothing anyway.
pub fn mesh_file(class: &Value) -> Option<String> {
    let collider: Description = serde::Deserialize::deserialize(class).ok()?;
    let is_of_a_mesh = matches!(collider.shape, Kind::ConvexHull | Kind::TriangleMesh);
    (collider.enabled && !collider.is_trigger && is_of_a_mesh && !collider.mesh.is_empty())
        .then_some(collider.mesh)
}

/// One such collider: the object it is on, and the file.
#[derive(Clone, PartialEq)]
pub struct Named {
    /// The object's id, as the scene knows it.
    pub id: String,
    /// What it is called.
    pub object: String,
    pub mesh: String,
}

/// Those of a level, as they are told to the Problems panel. They are taken
/// back when this goes.
#[derive(Default)]
pub struct Unread {
    found: BTreeMap<Entity, Named>,
    /// The name it publishes under, once it has.
    source: Option<String>,
    changed: bool,
}

impl Unread {
    /// Whether `instance` is one of them.
    pub fn contains(&self, instance: Entity) -> bool {
        self.found.contains_key(&instance)
    }

    pub fn instances(&self) -> impl Iterator<Item = Entity> + '_ {
        self.found.keys().copied()
    }

    /// Note what `instance` is now.
    pub fn set(&mut self, instance: Entity, now: Option<Named>) {
        if self.found.get(&instance) == now.as_ref() {
            return;
        }
        match now {
            Some(named) => self.found.insert(instance, named),
            None => self.found.remove(&instance),
        };
        self.changed = true;
    }

    /// Tell the panel, if anything changed.
    pub fn publish(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let source = self
            .source
            .get_or_insert_with(|| format!("NPC navmesh#{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        pulsar_findings::publish(source, self.found.values().map(finding).collect());
    }
}

impl Drop for Unread {
    fn drop(&mut self) {
        if let Some(source) = &self.source {
            pulsar_findings::publish(source, Vec::new());
        }
    }
}

/// What `world`'s object `owner` is called.
pub fn name_of(world: &World, owner: Entity) -> (String, String) {
    let id = world
        .get::<StableId>(owner)
        .map_or_else(|| format!("{owner:?}"), |id| id.0.clone());
    let name = world.get::<Name>(owner).map(|name| name.0.clone());
    let name = name.unwrap_or_else(|| id.clone());
    (id, name)
}

fn finding(named: &Named) -> Finding {
    let Named { id, object, mesh } = named;
    Finding::new(
        format!("collider-mesh:{id}:{mesh}"),
        Category::Project,
        Severity::Warning,
        format!("The collider of {object} is not part of the navmesh"),
    )
    .detail(format!(
        "It names the mesh file {mesh}, which physics does not simulate and the navmesh does not \
         read, so NPCs walk through it. Clear its mesh to use what the object shows, or give it a \
         box or another shape."
    ))
    .subject("NPC navigation")
    .location(Location::Object { id: id.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_solid_collider_with_a_mesh_file_is_named() {
        let of = |class| mesh_file(&class);
        for shape in ["ConvexHull", "TriangleMesh"] {
            let class = json!({ "shape": shape, "mesh": "rock.mesh" });
            assert_eq!(of(class).as_deref(), Some("rock.mesh"));
        }
        assert_eq!(of(json!({ "shape": "TriangleMesh" })), None);
        assert_eq!(of(json!({ "shape": "Box", "mesh": "rock.mesh" })), None);
        let off = json!({ "shape": "TriangleMesh", "mesh": "rock.mesh", "enabled": false });
        assert_eq!(of(off), None);
        let trigger = json!({ "shape": "TriangleMesh", "mesh": "rock.mesh", "is_trigger": true });
        assert_eq!(of(trigger), None);
    }
}
