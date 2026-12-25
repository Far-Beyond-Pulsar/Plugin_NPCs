//! What a level's colliders are made of, as triangles.
//!
//! The collider class belongs to the physics plugin, so it is read as its
//! contract (`pulsar.physics.classes`) gives it to anyone: by class name and
//! property. Only what stands still counts: a body that physics or a script
//! moves is not part of the ground.

use std::collections::HashMap;

use engine_backend::scene::pick::content_triangles;
use glam::{DMat4, DVec3, Vec3};
use npcs_nav::build::Solid;
use pulsar_scene_model::attachments;
use pulsar_scene_model::components::Parent;
use pulsar_scene_model::hierarchy_transform::{MAX_DEPTH, world_transform_of};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::instances::instance_engine_class;
use serde::Deserialize;

pub const COLLIDER: &str = "ColliderComponent";
const RIGID_BODY: &str = "RigidBodyComponent";
const CHARACTER: &str = "CharacterControllerComponent";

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

/// The properties of a collider that make its shape.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Collider {
    enabled: bool,
    shape: String,
    center: [f32; 3],
    half_extents: [f32; 3],
    radius: f32,
    height: f32,
    axis: String,
    mesh: String,
    is_trigger: bool,
}

impl Default for Collider {
    fn default() -> Self {
        Self {
            enabled: true,
            shape: "Box".into(),
            center: [0.0; 3],
            half_extents: [0.5; 3],
            radius: 0.5,
            height: 1.0,
            axis: "Y".into(),
            mesh: String::new(),
            is_trigger: false,
        }
    }
}

impl Collider {
    /// The collider component `instance`, if it is one that stands in the way.
    pub fn read(world: &World, instance: Entity) -> Option<Self> {
        let owner = attachments::owner_of(world, instance)?;
        if !attachments::is_enabled(world, instance) || moves(world, owner) {
            return None;
        }
        let data = instance_engine_class(world, instance)?.to_json().ok()?;
        let collider: Self = serde_json::from_value(data)
            .inspect_err(|error| tracing::warn!("a collider is left out of the navmesh: {error}"))
            .ok()?;
        (collider.enabled && !collider.is_trigger).then_some(collider)
    }

    /// Whether it is made from what its object shows.
    pub fn shows(&self) -> bool {
        matches!(self.shape.as_str(), "ConvexHull" | "TriangleMesh") && self.mesh.is_empty()
    }

    /// Its triangles in its object's space, and whether it is solid inside.
    /// `None` for one made from what its object shows.
    fn shape(&self) -> Option<(Vec<Vec3>, Vec<[u32; 3]>, bool)> {
        let (radius, half) = (self.radius.max(0.0), self.height.max(0.0) * 0.5);
        let (mut vertices, triangles) = match self.shape.as_str() {
            "Box" => {
                let size = Vec3::from_array(self.half_extents).max(Vec3::ZERO);
                let corner = |i: u32| size * Vec3::new(side(i & 1), side(i & 2), side(i & 4));
                let faces: [[u32; 4]; 6] = [
                    [2, 6, 7, 3],
                    [0, 1, 5, 4],
                    [0, 4, 6, 2],
                    [1, 3, 7, 5],
                    [0, 2, 3, 1],
                    [4, 5, 7, 6],
                ];
                (
                    (0..8).map(corner).collect(),
                    faces
                        .iter()
                        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
                        .collect(),
                )
            }
            "Cylinder" => turned(&[(0.0, -half), (radius, -half), (radius, half), (0.0, half)]),
            "Cone" => turned(&[(0.0, -half), (radius, -half), (0.0, half)]),
            "Sphere" | "Capsule" => {
                let half = if self.shape == "Sphere" { 0.0 } else { half };
                let quarter = sides(radius) / 4;
                let arc = |i: u32| {
                    let (sin, cos) =
                        (i as f32 / quarter as f32 * std::f32::consts::FRAC_PI_2).sin_cos();
                    (cos * radius, sin * radius)
                };
                let below = (0..=quarter).rev().map(arc).map(|(x, y)| (x, -y - half));
                let above = (0..=quarter).map(arc).map(|(x, y)| (x, y + half));
                turned(&below.chain(above).collect::<Vec<_>>())
            }
            _ => return None,
        };
        // Its axis, then its place.
        for vertex in &mut vertices {
            let Vec3 { x, y, z } = *vertex;
            *vertex = match self.axis.as_str() {
                "X" if self.shape != "Box" => Vec3::new(y, -x, z),
                "Z" if self.shape != "Box" => Vec3::new(x, -z, y),
                _ => *vertex,
            } + Vec3::from_array(self.center);
        }
        Some((vertices, triangles, true))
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

/// Whether physics or a script moves `object`.
fn moves(world: &World, object: Entity) -> bool {
    let mut at = Some(object);
    for _ in 0..MAX_DEPTH {
        let Some(object) = at else { break };
        for instance in attachments::instances(world, object) {
            let Some(meta) = attachments::meta(world, instance) else {
                continue;
            };
            if !attachments::is_enabled(world, instance) {
                continue;
            }
            if meta.class_name == CHARACTER {
                return true;
            }
            if meta.class_name == RIGID_BODY {
                let data = instance_engine_class(world, instance)
                    .and_then(|class| class.to_json().ok())
                    .unwrap_or_default();
                return data["enabled"] != false && data["body_type"] != "Static";
            }
        }
        at = world.get::<Parent>(object).map(|parent| parent.0);
    }
    false
}

/// Where physics puts a collider of `owner`: its object's place and turn. A
/// collider's sizes are metres, so scale does not count.
pub fn placed(world: &World, owner: Entity) -> Option<DMat4> {
    let at = world_transform_of(world, owner)?;
    let [x, y, z] = at.rotation.map(|degrees| f64::from(degrees).to_radians());
    let turn = glam::DQuat::from_euler(glam::EulerRot::YXZ, y, x, z);
    Some(DMat4::from_rotation_translation(
        turn,
        DVec3::from_array(at.position),
    ))
}

/// The triangles each of `owners`' objects shows, with everything under it,
/// in the frame its collider is placed in. A triangle belongs to the nearest
/// owner above it. One that shows nothing (yet) is absent.
pub fn shown(world: &World, owners: &HashMap<Entity, DMat4>) -> HashMap<Entity, Vec<[Vec3; 3]>> {
    let into: HashMap<Entity, DMat4> = owners
        .iter()
        .map(|(&owner, at)| (owner, at.inverse()))
        .collect();
    let claimed = |mut at: Entity| {
        for _ in 0..MAX_DEPTH {
            if into.contains_key(&at) {
                return Some(at);
            }
            at = world.get::<Parent>(at)?.0;
        }
        None
    };
    let mut found: HashMap<Entity, Vec<[Vec3; 3]>> = HashMap::new();
    let mut current: Option<(Entity, Option<(Entity, DMat4)>)> = None;
    let wanted = |object| claimed(object).is_some();
    content_triangles(world, &wanted, &mut |object, corners| {
        if current.is_none_or(|(last, _)| last != object) {
            let place = claimed(object).and_then(|owner| {
                let matrix =
                    pulsar_scene_model::hierarchy_transform::world_matrix_of(world, object)?;
                Some((owner, into[&owner] * matrix))
            });
            current = Some((object, place));
        }
        if let Some((_, Some((owner, matrix)))) = current {
            let corners = corners.map(|c| {
                matrix
                    .transform_point3(DVec3::new(c.x.into(), c.y.into(), c.z.into()))
                    .as_vec3()
            });
            found.entry(owner).or_default().push(corners);
        }
        true
    });
    found
}

/// `collider`, placed at `at`; `shown` is what its object shows, for one that
/// is made from it.
pub fn solid(collider: &Collider, at: DMat4, shown: Option<&[[Vec3; 3]]>) -> Option<Solid> {
    let origin = at.w_axis.truncate();
    let turn = glam::DMat3::from_mat4(at);
    let turned = |v: Vec3| (turn * v.as_dvec3()).as_vec3();
    if !collider.shows() {
        let (vertices, triangles, filled) = collider.shape()?;
        return Some(Solid {
            origin,
            vertices: vertices.into_iter().map(turned).collect(),
            triangles,
            filled,
        });
    }
    // A convex hull is walked on as what it is made from: the hull itself
    // only bridges its hollows.
    let corners = shown?;
    let vertices = corners.iter().flatten().map(|&v| turned(v)).collect();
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
        let shapes = [
            ("Box", "Y", [0.5, 0.5, 0.5], 1.0),
            ("Sphere", "Y", [0.5, 0.5, 0.5], 0.523),
            ("Cylinder", "Y", [0.5, 1.0, 0.5], 1.571),
            ("Cylinder", "X", [1.0, 0.5, 0.5], 1.571),
            ("Cone", "Z", [0.5, 0.5, 1.0], 0.523),
            ("Capsule", "Z", [0.5, 0.5, 1.5], 2.094),
        ];
        for (shape, axis, size, volume) in shapes {
            let collider = Collider {
                shape: shape.into(),
                axis: axis.into(),
                height: 2.0,
                ..Collider::default()
            };
            let (vertices, triangles, _) = collider.shape().unwrap();
            let corner = |i: u32| vertices[i as usize];
            let high = vertices.iter().copied().reduce(Vec3::max).unwrap();
            assert!(
                high.abs_diff_eq(Vec3::from_array(size), 0.01),
                "{shape} {axis}: {high}"
            );
            let filled: f32 = triangles
                .iter()
                .map(|&[a, b, c]| corner(a).dot(corner(b).cross(corner(c))) / 6.0)
                .sum();
            assert!(
                filled <= volume + 0.01 && filled > volume * 0.92,
                "{shape} {axis}: {filled} for {volume}"
            );
        }
    }

    #[test]
    fn a_cone_along_z_points_that_way() {
        // Physics turns Y onto Z by 90 degrees about X.
        let collider = Collider {
            shape: "Cone".into(),
            axis: "Z".into(),
            height: 2.0,
            ..Collider::default()
        };
        let (vertices, ..) = collider.shape().unwrap();
        let tip = vertices
            .iter()
            .filter(|v| v.x.abs() + v.y.abs() < 1e-5)
            .map(|v| v.z)
            .fold(f32::MIN, f32::max);
        assert!((tip - 1.0).abs() < 1e-5, "{tip}");
    }
}
