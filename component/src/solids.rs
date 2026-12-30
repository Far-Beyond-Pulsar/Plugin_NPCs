//! What a level's colliders are made of, as triangles.
//!
//! Which shape a collider stands for and where it is, the physics plugin says
//! (`physics_api::collider`). Only what stands still is part of the ground: a
//! body that physics moves is left out, and one that a script moves
//! ([`is_carried`]) is in the way of those who fly or swim alone.

use std::collections::HashSet;

use engine_backend::scene::asset_geometry::asset_geometry;
use engine_backend::scene::content::triangles_of;
use glam::{DMat4, DVec3, Vec3};
use npcs_nav::build::Solid;
use physics_api::body::{BodyType, RigidBody};
use physics_api::character::CharacterController;
use physics_api::collider::{ColliderShape, Description, Placed};
use physics_api::world::Shape;
use pulsar_scene_model::SceneWorldExt;
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::{Parent, StableId};
use pulsar_scene_model::hierarchy_transform::{MAX_DEPTH, world_matrix_of, world_transform_of};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::instance_engine_class;
use serde::Deserialize;

#[cfg(feature = "editor")]
use crate::unread::{self, Named};

pub const COLLIDER: &str = "ColliderComponent";
const CHARACTER: &str = CharacterController::CLASS;

/// How closely round shapes are followed: how many metres off one may be, and
/// between how many sides.
const OFF: f32 = 0.03;
const SIDES: u32 = 16;
const MOST_SIDES: u32 = 256;

/// FNV-1a: the same on every machine and in every version, as a stamp in a
/// file has to be.
pub struct Hash(u64);

impl Default for Hash {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hash {
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// The collider component `instance`, in its object's space and as large as its
/// object makes it, if it is one that stands in the way.
pub fn read(world: &World, instance: Entity) -> Option<Placed> {
    let owner = attachments::owner_of(world, instance)?;
    if !attachments::is_enabled(world, instance) || mover(world, owner) == Some(Mover::Physics) {
        return None;
    }
    let class = instance_engine_class(world, instance)?.to_json().ok()?;
    let collider = Description::deserialize(&class)
        .inspect_err(|error| tracing::warn!("a collider is left out of the navmesh: {error}"));
    let scale = scale_of(world, owner).to_array();
    let placed = collider.ok()?.placed(scale)?;
    (!placed.trigger).then_some(placed)
}

/// Whether the collider component `instance` is on a body that follows its
/// object, wherever a script puts that.
pub fn is_carried(world: &World, instance: Entity) -> bool {
    let owner = attachments::owner_of(world, instance);
    owner.is_some_and(|owner| mover(world, owner) == Some(Mover::Script))
}

/// The mesh file `instance` names, when `collider` is read from one.
pub fn named_file(world: &World, instance: Entity, collider: &Placed) -> Option<String> {
    if !matches!(collider.shape, ColliderShape::File { .. }) {
        return None;
    }
    let class = instance_engine_class(world, instance)?.to_json().ok()?;
    Some(Description::deserialize(&class).ok()?.mesh)
}

/// The scale of `owner`, which a shape read from a file takes, and one of its
/// own sizes when it is set to.
pub fn scale_of(world: &World, owner: Entity) -> Vec3 {
    world_transform_of(world, owner).map_or(Vec3::ONE, |at| Vec3::from_array(at.scale))
}

/// The triangles of the file at `path`, as large as `scale` makes them. `None`
/// when it cannot be read or has none.
pub fn file_triangles(path: &str, scale: Vec3) -> Option<Vec<[Vec3; 3]>> {
    let asset = asset_geometry(path)?;
    let corner = |index: u32| {
        let vertex = asset.vertices.get(index as usize)?;
        Some(Vec3::from_array(*vertex) * scale)
    };
    // A mirrored file keeps its triangles facing outwards.
    let mirrored = scale.x * scale.y * scale.z < 0.0;
    let triangles: Vec<[Vec3; 3]> = asset
        .triangles
        .iter()
        .filter_map(|&[a, b, c]| {
            let [b, c] = if mirrored { [c, b] } else { [b, c] };
            Some([corner(a)?, corner(b)?, corner(c)?])
        })
        .collect();
    (!triangles.is_empty()).then_some(triangles)
}

/// What the Problems panel is told of the collider component `instance`, when
/// the mesh file it names gives no ground.
#[cfg(feature = "editor")]
pub fn unread(world: &World, instance: Entity) -> Option<Named> {
    if !world.is_alive(instance) {
        return None;
    }
    let owner = attachments::owner_of(world, instance)?;
    if !attachments::is_enabled(world, instance) || mover(world, owner).is_some() {
        return None;
    }
    let class = instance_engine_class(world, instance)?.to_json().ok()?;
    let (id, object) = unread::name_of(world, owner);
    Some(Named {
        id,
        object,
        mesh: unread::mesh_file(&class)?,
    })
}

/// Whether it is made from what its object shows.
pub fn shows(collider: &Placed) -> bool {
    matches!(collider.shape, ColliderShape::Shown { .. })
}

/// The triangles of `shape`, around its centre.
fn triangles(shape: Shape) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let round = |radius: f32, half: f32| {
        let quarter = sides(radius) / 4;
        let arc = |i: u32| {
            let (sin, cos) = (i as f32 / quarter as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
            (cos * radius, sin * radius)
        };
        let below = (0..=quarter).rev().map(arc).map(|(x, y)| (x, -y - half));
        let above = (0..=quarter).map(arc).map(|(x, y)| (x, y + half));
        turned(&below.chain(above).collect::<Vec<_>>())
    };
    match shape {
        Shape::Box { half_extents } => {
            let corner = |i: u32| half_extents * Vec3::new(side(i & 1), side(i & 2), side(i & 4));
            let faces: [[u32; 4]; 6] = [
                [2, 6, 7, 3],
                [0, 1, 5, 4],
                [0, 4, 6, 2],
                [1, 3, 7, 5],
                [0, 2, 3, 1],
                [4, 5, 7, 6],
            ];
            let halves = |&[a, b, c, d]: &[u32; 4]| [[a, b, c], [a, c, d]];
            (
                (0..8).map(corner).collect(),
                faces.iter().flat_map(halves).collect(),
            )
        }
        Shape::Sphere { radius } => round(radius, 0.0),
        Shape::Capsule { radius, height } => round(radius, height * 0.5),
        Shape::Cylinder { radius, height } => {
            let half = height * 0.5;
            turned(&[(0.0, -half), (radius, -half), (radius, half), (0.0, half)])
        }
        Shape::Cone { radius, height } => {
            let half = height * 0.5;
            turned(&[(0.0, -half), (radius, -half), (0.0, half)])
        }
    }
}

fn side(bit: u32) -> f32 {
    if bit == 0 { -1.0 } else { 1.0 }
}

/// How many sides stand for a circle: none is far inside it, however large.
fn sides(radius: f32) -> u32 {
    let half = (1.0 - OFF / radius.max(1.0)).acos();
    let sides = (std::f32::consts::PI / half).ceil() as u32;
    sides.next_multiple_of(4).clamp(SIDES, MOST_SIDES)
}

/// The surface that `profile` (distance from the Y axis, height), from the
/// bottom up, makes when it is turned around the axis.
fn turned(profile: &[(f32, f32)]) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let widest = profile.iter().map(|&(radius, _)| radius);
    let sides = sides(widest.fold(0.0, f32::max));
    let mut vertices = Vec::new();
    for &(radius, height) in profile {
        for i in 0..sides {
            let (sin, cos) = (i as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
            vertices.push(Vec3::new(cos * radius, height, sin * radius));
        }
    }
    let mut triangles = Vec::new();
    for ring in 1..profile.len() as u32 {
        for i in 0..sides {
            let next = (i + 1) % sides;
            let (a, b) = ((ring - 1) * sides + i, (ring - 1) * sides + next);
            let (c, d) = (ring * sides + i, ring * sides + next);
            triangles.extend([[a, c, b], [b, c, d]]);
        }
    }
    let area = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|i| vertices[i as usize]);
        (b - a).cross(c - a).length_squared()
    };
    triangles.retain(|triangle| area(triangle) > 1e-12);
    (vertices, triangles)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mover {
    /// Forces, or it walks.
    Physics,
    Script,
}

/// Whether a component of `class` may move the object it is on.
pub fn is_body(class: &str) -> bool {
    class == CHARACTER || class == RigidBody::CLASS
}

/// What moves `object`; `None` for one that stands still.
fn mover(world: &World, object: Entity) -> Option<Mover> {
    let bodies = RigidBody::resolve();
    let mut at = Some(object);
    for _ in 0..MAX_DEPTH {
        let object = at?;
        for instance in attachments::instances(world, object) {
            let Some(meta) = attachments::meta(world, instance) else {
                continue;
            };
            if !attachments::is_enabled(world, instance) {
                continue;
            }
            if meta.class_name == CHARACTER {
                return Some(Mover::Physics);
            }
            if meta.class_name == RigidBody::CLASS {
                let Some(bodies) = bodies else {
                    return Some(Mover::Physics);
                };
                if bodies.enabled.get(world, instance) == Some(&false) {
                    return None;
                }
                return match bodies.body_type.get(world, instance) {
                    Some(BodyType::Static) => None,
                    Some(BodyType::Kinematic) => Some(Mover::Script),
                    _ => Some(Mover::Physics),
                };
            }
        }
        at = world.get::<Parent>(object).map(|parent| parent.0);
    }
    None
}

/// Where physics puts a collider of `owner`: its object's place and turn. Its
/// scale is in the collider's sizes already ([`read`]).
pub fn placed(world: &World, owner: Entity) -> Option<DMat4> {
    let at = world_transform_of(world, owner)?;
    let [x, y, z] = at.rotation.map(|degrees| f64::from(degrees).to_radians());
    let turn = glam::DQuat::from_euler(glam::EulerRot::YXZ, y, x, z);
    Some(DMat4::from_rotation_translation(
        turn,
        DVec3::from_array(at.position),
    ))
}

/// The nearest of `owners` that `object` is, or is under: what the object shows
/// is part of its collider. `None` when there is none.
fn owner_above(world: &World, owners: &HashSet<Entity>, object: Entity) -> Option<Entity> {
    let mut at = object;
    for _ in 0..MAX_DEPTH {
        if owners.contains(&at) {
            return Some(at);
        }
        at = world.get::<Parent>(at)?.0;
    }
    None
}

/// The triangles that `owner`, one of `owners`, shows with everything under it,
/// in the frame its collider is placed in: `placed`. What is under another of
/// `owners` is part of that one.
pub fn shown(
    world: &World,
    owners: &HashSet<Entity>,
    owner: Entity,
    placed: DMat4,
) -> Vec<[Vec3; 3]> {
    let into = placed.inverse();
    let below = world.descendants_of(Some(owner));
    let own = below
        .into_iter()
        .filter(|&object| owner_above(world, owners, object) == Some(owner));
    let objects: HashSet<Entity> = [owner].into_iter().chain(own).collect();
    let mut parts = triangles_of(world, &objects);
    // A level that streams makes its objects in another order each time, and the
    // same solid has the same stamp.
    parts.sort_by_cached_key(|&(object, _)| world.get::<StableId>(object).map(|id| id.0.clone()));
    let mut found = Vec::new();
    for (object, triangles) in parts {
        let Some(matrix) = world_matrix_of(world, object).map(|matrix| into * matrix) else {
            continue;
        };
        triangles(&mut |corners| {
            found.push(corners.map(|corner| matrix.transform_point3(corner.as_dvec3()).as_vec3()));
        });
    }
    found
}

/// `collider`, placed at `at`; `shown` is what its object shows, or the file
/// it names holds, for one that is made from it.
pub fn solid(collider: &Placed, at: DMat4, shown: Option<&[[Vec3; 3]]>) -> Option<Solid> {
    let origin = at.w_axis.truncate();
    let turn = glam::DMat3::from_mat4(at);
    let turned = |v: Vec3| (turn * v.as_dvec3()).as_vec3();
    let placed = |v: Vec3| turned(collider.position + collider.rotation * v);
    if let ColliderShape::Is(shape) = collider.shape {
        let (vertices, triangles) = triangles(shape);
        return Some(Solid {
            origin,
            vertices: vertices.into_iter().map(placed).collect(),
            triangles,
            filled: true,
        });
    }
    // A convex hull is walked on as what it is made from: the hull itself
    // only bridges its hollows.
    let corners = shown?;
    let vertices = corners.iter().flatten().map(|&v| placed(v)).collect();
    let triangles = (0..corners.len() as u32)
        .map(|i| [i * 3, i * 3 + 1, i * 3 + 2])
        .collect();
    Some(Solid {
        origin,
        vertices,
        triangles,
        filled: false,
    })
}

/// The same for the same solid in the same place, whatever made it.
pub fn stamp(solid: &Solid) -> u64 {
    let mut hash = Hash::default();
    for metres in solid.origin.to_array() {
        hash.write(&metres.to_le_bytes());
    }
    for number in solid.vertices.iter().flat_map(|v| v.to_array()) {
        hash.write(&number.to_le_bytes());
    }
    for index in solid.triangles.iter().flatten() {
        hash.write(&index.to_le_bytes());
    }
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_ball_is_as_round_as_a_small_one() {
        for radius in [0.5, 8.0, 40.0] {
            let half = std::f32::consts::PI / sides(radius) as f32;
            assert!(radius * (1.0 - half.cos()) <= OFF * 1.01, "{radius}");
        }
        assert_eq!((sides(0.5), sides(1.0e6)), (SIDES, MOST_SIDES));
    }

    /// Every shape is closed, faces outwards and has the size it says.
    #[test]
    fn shapes_are_closed_and_face_outwards() {
        let (radius, height) = (0.5, 2.0);
        let half_extents = Vec3::splat(0.5);
        let shapes = [
            (Shape::Box { half_extents }, [0.5, 0.5, 0.5], 1.0),
            (Shape::Sphere { radius }, [0.5, 0.5, 0.5], 0.523),
            (Shape::Cylinder { radius, height }, [0.5, 1.0, 0.5], 1.571),
            (Shape::Cone { radius, height }, [0.5, 1.0, 0.5], 0.523),
            (Shape::Capsule { radius, height }, [0.5, 1.5, 0.5], 2.094),
        ];
        for (shape, size, volume) in shapes {
            let (vertices, triangles) = triangles(shape);
            let corner = |i: u32| vertices[i as usize];
            let high = vertices.iter().copied().reduce(Vec3::max).unwrap();
            assert!(
                high.abs_diff_eq(Vec3::from_array(size), 0.01),
                "{shape:?}: {high}"
            );
            let filled: f32 = triangles
                .iter()
                .map(|&[a, b, c]| corner(a).dot(corner(b).cross(corner(c))) / 6.0)
                .sum();
            assert!(
                filled <= volume + 0.01 && filled > volume * 0.92,
                "{shape:?}: {filled} for {volume}"
            );
        }
    }

    /// A collider stands in the navmesh as it is turned in its object.
    #[test]
    fn a_turned_collider_stands_turned() {
        let half_extents = Vec3::new(2.0, 0.1, 1.0);
        let wall = Placed {
            shape: ColliderShape::Is(Shape::Box { half_extents }),
            position: Vec3::new(0.0, 5.0, 0.0),
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            trigger: false,
        };
        let solid = solid(&wall, DMat4::IDENTITY, None).unwrap();
        let high = solid.vertices.iter().copied().reduce(Vec3::max).unwrap();
        assert!(high.abs_diff_eq(Vec3::new(0.1, 7.0, 1.0), 1e-5), "{high}");
    }

    /// So does one made from what its object shows.
    #[test]
    fn what_an_object_shows_is_turned_with_its_collider() {
        let shown = Placed {
            shape: ColliderShape::Shown { hull: false },
            position: Vec3::Y,
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            trigger: false,
        };
        let floor = [[Vec3::ZERO, Vec3::X * 2.0, Vec3::Z]];
        let at = DMat4::from_translation(DVec3::new(10.0, 0.0, 0.0));
        let solid = solid(&shown, at, Some(&floor)).unwrap();
        assert_eq!(solid.origin, DVec3::new(10.0, 0.0, 0.0));
        let stands = [Vec3::Y, Vec3::Y * 3.0, Vec3::new(0.0, 1.0, 1.0)];
        for (vertex, wanted) in solid.vertices.iter().zip(stands) {
            assert!(vertex.abs_diff_eq(wanted, 1e-5), "{vertex} for {wanted}");
        }
    }
}
