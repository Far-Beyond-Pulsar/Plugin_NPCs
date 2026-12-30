//! NPCs that fly see what a script moves: a door that opens and shuts, a lift.

mod game;

use engine_class_derive::{engine_class, register_world_component};
use game::{FRAME, Game};
use glam::DVec3;
use npcs_plugin::npcs_component::NavAgentComponent;
use npcs_plugin::npcs_component::agent::{self, Goal, Movement, Status};
use physics_api::body::BodyType;
use pulsar_scene_model::Transform;
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scenedb::{Component, Entity};

/// Stands for the physics plugin's, which is not linked here.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct ColliderComponent {
    #[property]
    pub half_extents: [f32; 3],
}

#[register_world_component]
impl ColliderComponent {}

/// The same: everything that its contract names.
#[engine_class(
    category = "Test",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct RigidBodyComponent {
    #[property]
    pub enabled: bool,
    #[property]
    pub body_type: BodyType,
    #[property]
    pub mass: f32,
    #[property]
    pub custom_center_of_mass: bool,
    #[property]
    pub center_of_mass: [f32; 3],
    #[property]
    pub inertia: [f32; 3],
    #[property]
    pub smooth_motion: bool,
    #[property]
    pub linear_velocity: [f32; 3],
    #[property]
    pub angular_velocity: [f32; 3],
}

#[register_world_component]
impl RigidBodyComponent {}

/// Half of what a bird is wide, and high.
const RADIUS: f64 = 0.3;
const HALF: f64 = 0.9;

fn attach<T: Component>(game: &mut Game, object: Entity, class: &str, component: T) {
    let new = NewInstance::new(class);
    let instance = attachments::spawn_instance(&mut game.world, object, new).unwrap();
    game.world.insert(instance, component);
}

/// A box around `at`; with `body`, on a body of that type.
fn solid(game: &mut Game, at: DVec3, half: DVec3, body: Option<BodyType>) -> Entity {
    let half_extents = half.as_vec3().to_array();
    let (object, plain) = game.object(at, ());
    attachments::detach(&mut game.world, plain);
    let collider = ColliderComponent { half_extents };
    attach(game, object, "ColliderComponent", collider);
    if let Some(body_type) = body {
        let body = RigidBodyComponent {
            enabled: true,
            body_type,
            ..RigidBodyComponent::default()
        };
        attach(game, object, "RigidBodyComponent", body);
    }
    object
}

fn put(game: &mut Game, object: Entity, at: DVec3) {
    let mut pose = game.world.get::<Transform>(object).unwrap().load();
    pose.position = at.to_array();
    game.world.insert(object, Transform::new(pose));
}

fn bird(game: &mut Game, at: DVec3) -> (Entity, Entity) {
    let bird = NavAgentComponent {
        movement: Movement::Flying,
        walk_speed: 5.0,
        ..NavAgentComponent::default()
    };
    game.object(at, bird)
}

/// How far the body of a bird at `at` is in a box, metres.
fn inside(at: DVec3, middle: DVec3, half: DVec3) -> f64 {
    let off = (at + DVec3::Y * HALF - middle).abs();
    let room = half + DVec3::new(RADIUS, HALF, RADIUS) - off;
    room.min_element().max(0.0)
}

const DOOR: DVec3 = DVec3::new(0.0, 40.0, 0.0);
const LEAF: DVec3 = DVec3::new(0.3, 40.0, 1.5);
const OPEN: DVec3 = DVec3::new(0.0, 40.0, 3.0);

/// A wall across the way, far higher than anyone flies over in time, with a
/// doorway 3 m wide and a door that is shut.
fn doorway(body: Option<BodyType>) -> (Game, Entity) {
    let mut game = Game::without_navmesh();
    game.field.load();
    for side in [-1.0, 1.0] {
        let at = DVec3::new(0.0, 40.0, side * 21.5);
        solid(&mut game, at, DVec3::new(0.5, 40.0, 20.0), None);
    }
    let door = solid(&mut game, DOOR, LEAF, body);
    (game, door)
}

/// Seconds until it is there, and how far it was in the door at most.
fn cross(game: &mut Game, who: (Entity, Entity), door: Entity, to: DVec3) -> (f64, f64) {
    agent::move_to(&mut game.world, who.1, Goal::Point(to)).unwrap();
    let (mut frames, mut deepest) = (0, 0.0_f64);
    while agent::status(&game.world, who.1) == Status::Moving {
        game.frame();
        frames += 1;
        assert!(frames < 60 * 60, "on its way for a minute");
        deepest = deepest.max(inside(game.at(who.0), game.at(door), LEAF));
    }
    assert_eq!(agent::status(&game.world, who.1), Status::Arrived);
    (f64::from(frames) * f64::from(FRAME), deepest)
}

const WEST: DVec3 = DVec3::new(-6.0, 2.0, 0.0);
const EAST: DVec3 = DVec3::new(6.0, 2.0, 0.0);

fn uses(body: Option<BodyType>) {
    let (mut game, door) = doorway(body);
    let who = bird(&mut game, WEST);
    for _ in 0..60 {
        game.frame();
    }
    // Shut: round the end of the wall.
    let (shut, deepest) = cross(&mut game, who, door, EAST);
    assert!(shut > 10.0 && deepest < 0.05, "{shut} s, {deepest} m in it");
    // It slides open.
    for step in 1..=60 {
        put(&mut game, door, DOOR.lerp(OPEN, f64::from(step) / 60.0));
        game.frame();
    }
    for _ in 0..60 {
        game.frame();
    }
    let (open, deepest) = cross(&mut game, who, door, WEST);
    assert!(open < 5.0 && deepest < 0.05, "{open} s, {deepest} m in it");
    // And shuts again while it is on its way through.
    agent::move_to(&mut game.world, who.1, Goal::Point(EAST)).unwrap();
    let mut deepest = 0.0_f64;
    for step in 1..=120 {
        put(&mut game, door, OPEN.lerp(DOOR, f64::from(step) / 120.0));
        game.frame();
        deepest = deepest.max(inside(game.at(who.0), game.at(door), LEAF));
    }
    assert!(deepest < 0.2, "{deepest} m in it");
    let (_, deepest) = cross(&mut game, who, door, EAST);
    assert!(deepest < 0.2, "{deepest} m in it");
}

#[test]
fn a_door_that_a_script_moves_opens_and_shuts_the_way() {
    uses(None);
}

#[test]
fn so_does_one_on_a_kinematic_body() {
    uses(Some(BodyType::Kinematic));
}

#[test]
fn what_physics_moves_is_not_in_the_way() {
    let (mut game, door) = doorway(Some(BodyType::Dynamic));
    let who = bird(&mut game, WEST);
    for _ in 0..60 {
        game.frame();
    }
    assert!(cross(&mut game, who, door, EAST).0 < 5.0);
}

#[test]
fn nobody_ends_up_in_a_lift_that_comes_up() {
    let mut game = Game::without_navmesh();
    game.field.load();
    let half = DVec3::new(2.0, 0.25, 2.0);
    let start = DVec3::new(0.0, 1.0, 0.0);
    let lift = solid(&mut game, start, half, Some(BodyType::Kinematic));
    let (object, _) = bird(&mut game, DVec3::new(0.3, 4.0, 0.2));
    for _ in 0..60 {
        game.frame();
    }
    let mut deepest = 0.0_f64;
    for step in 1..=300 {
        // 2 m/s.
        put(&mut game, lift, start + DVec3::Y * f64::from(step) / 30.0);
        game.frame();
        deepest = deepest.max(inside(game.at(object), game.at(lift), half));
    }
    for _ in 0..60 {
        game.frame();
    }
    let left = inside(game.at(object), game.at(lift), half);
    assert!(left < 0.01, "{left} m in it");
    assert!(deepest < 0.25, "{deepest} m in it on the way");
}

#[test]
fn it_does_not_stand_in_its_own_way() {
    let mut game = Game::without_navmesh();
    game.field.load();
    let (object, agent) = bird(&mut game, WEST);
    let collider = ColliderComponent {
        half_extents: [0.4; 3],
    };
    attach(&mut game, object, "ColliderComponent", collider);
    for _ in 0..60 {
        game.frame();
    }
    let lift = solid(&mut game, DVec3::Y * -20.0, DVec3::ONE, None);
    assert!(cross(&mut game, (object, agent), lift, EAST).0 < 5.0);
}
