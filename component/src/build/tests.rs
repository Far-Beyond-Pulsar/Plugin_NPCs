use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::attachments::NewInstance;
use pulsar_scene_model::components::TransformValue;
use pulsar_scenedb::{Component, SharedChangeTracker};
use pulsar_solids::absent;

use super::*;

/// Stands for the physics plugin's, which is not linked here: a box, under the
/// names that one is saved with.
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

fn world() -> World {
    let mut world = World::new();
    world.attach_change_tracker(SharedChangeTracker::new());
    world
}

/// An object at `at` with `component` of the class `class` on it: both.
fn object<T: Component>(
    world: &mut World,
    at: DVec3,
    class: &str,
    component: T,
) -> (Entity, Entity) {
    let object = world.spawn();
    move_to(world, object, at);
    let instance = attachments::spawn_instance(world, object, NewInstance::new(class));
    let instance = instance.expect("the object was just made");
    world.insert(instance, component);
    (object, instance)
}

fn move_to(world: &mut World, object: Entity, at: DVec3) {
    let place = TransformValue {
        position: at.to_array(),
        ..TransformValue::default()
    };
    world.insert(object, Transform::new(place));
}

fn collider(world: &mut World, at: DVec3, half_extents: [f32; 3]) -> Entity {
    object(world, at, COLLIDER, ColliderComponent { half_extents }).0
}

/// What waits a while for the next change is due now.
fn hurry(builder: &mut NavmeshBuilder) {
    let waiting = [&mut builder.due, &mut builder.dug_due, &mut builder.fit_due];
    for due in waiting.into_iter().flatten() {
        *due = Instant::now();
    }
}

fn is_done(builder: &NavmeshBuilder, world: &World) -> bool {
    let navigation = navigation::of(world);
    let is_settling = navigation.is_some_and(|navigation| navigation.read().is_settling());
    builder.scanned && builder.is_quiet() && !is_settling
}

/// The editor's frames until every tile was looked at.
fn settle(builder: &mut NavmeshBuilder, world: &mut World) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        builder.update(world);
        if is_done(builder, world) {
            return;
        }
        assert!(Instant::now() < until, "the navmesh never settled");
        hurry(builder);
        std::thread::yield_now();
    }
}

/// A navmesh that fits its level, saved with the box from `low` to `high`.
fn saved_with(at: DVec3, low: DVec3, high: DVec3) -> NavmeshComponent {
    NavmeshComponent {
        size: (high - low).as_vec3().to_array(),
        middle: ((low + high) * 0.5 - at).as_vec3().to_array(),
        ..NavmeshComponent::of_level()
    }
}

fn size(world: &World, instance: Entity) -> [f32; 3] {
    let navmesh = world.get::<NavmeshComponent>(instance);
    navmesh.expect("the navmesh is still there").size
}

const LOW: DVec3 = DVec3::new(-64.0, -8.0, -64.0);
const HIGH: DVec3 = DVec3::new(96.0, 8.0, 96.0);
const FAR_REGION: Area = Area {
    min: [512.0, 0.0],
    max: [1024.0, 512.0],
};

/// Its box is kept as f32 beside its object. At 10.3 the low side comes back
/// a hair lower than it was, and at 5.0 it does not.
#[test]
fn a_navmesh_keeps_its_box_while_a_region_is_closed() {
    for x in [10.3, 0.1, 5.0, -7.7] {
        let mut world = world();
        let at = DVec3::new(x, 0.0, 0.0);
        let navmesh = saved_with(at, LOW, HIGH);
        let (_, instance) = object(&mut world, at, "NavmeshComponent", navmesh);
        for _ in 0..3 {
            // Each has only what was saved to go by, as a session has.
            let mut builder = NavmeshBuilder {
                absent: Arc::from([FAR_REGION]),
                ..NavmeshBuilder::default()
            };
            builder.fit(&mut world);
            assert_eq!(size(&world, instance), [160.0, 16.0, 160.0], "at {x}");
        }
    }
}

/// The box is around the level, which does not move along.
#[test]
fn dragging_a_navmesh_does_not_make_it_larger() {
    let mut world = world();
    let navmesh = saved_with(DVec3::ZERO, LOW, HIGH);
    let (home, instance) = object(&mut world, DVec3::ZERO, "NavmeshComponent", navmesh);
    let mut builder = NavmeshBuilder {
        absent: Arc::from([FAR_REGION]),
        ..NavmeshBuilder::default()
    };
    builder.fit(&mut world);
    for step in 1..=20 {
        move_to(&mut world, home, DVec3::X * f64::from(step) * 0.7);
        builder.fit(&mut world);
        assert_eq!(size(&world, instance), [160.0, 16.0, 160.0], "step {step}");
    }
}

/// A box that is larger than the level (one that a closed region made grow)
/// fits again once all of the level is open, though no collider came with it.
#[test]
fn a_box_that_is_too_large_fits_again_when_all_regions_are_open() {
    let mut world = world();
    let at = DVec3::new(10.3, 0.0, 0.0);
    let side = DVec3::new(128.0, 8.0, 128.0);
    let navmesh = saved_with(at, -side, side);
    let (_, instance) = object(&mut world, at, "NavmeshComponent", navmesh);
    collider(&mut world, DVec3::Y * -0.5, [20.0, 0.5, 20.0]);
    absent::set(&world, &[FAR_REGION]);
    let mut builder = NavmeshBuilder::default();
    settle(&mut builder, &mut world);
    assert_eq!(size(&world, instance), [256.0, 16.0, 256.0]);
    absent::set(&world, &[]);
    settle(&mut builder, &mut world);
    assert_eq!(size(&world, instance), [64.0, 16.0, 64.0]);
}

/// The game's frames until every tile was looked at that can be now.
fn play_on(world: &mut World) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        play(world);
        let builder = builder_of(world);
        let mut builder = builder.lock();
        if is_done(&builder, world) {
            return;
        }
        assert!(Instant::now() < until, "the navmesh never settled");
        hurry(&mut builder);
        drop(builder);
        std::thread::yield_now();
    }
}

fn builder_of(world: &World) -> Arc<Mutex<NavmeshBuilder>> {
    let playing = world.query::<&Playing>().next();
    let (_, playing) = playing.expect("the level is played");
    playing.0.clone()
}

/// How long the way from one side of the wall to the other is.
fn way(world: &World) -> f64 {
    let navigation = navigation::of(world).expect("the level has a navmesh");
    let (from, to) = (DVec3::X * -10.0, DVec3::X * 10.0);
    let route = navigation.read().route("", from, to);
    let route = route.expect("there is a way");
    assert!(!route.partial, "it leads all the way");
    route.length
}

/// A game on a floor of a level that streams, with a navmesh over it.
fn streaming_game() -> World {
    let mut world = world();
    absent::set(&world, &[Area::EVERYWHERE]);
    collider(&mut world, DVec3::Y * -0.5, [20.0, 0.5, 20.0]);
    let navmesh = NavmeshComponent {
        size: [40.0, 10.0, 40.0],
        ..NavmeshComponent::default()
    };
    object(&mut world, DVec3::ZERO, "NavmeshComponent", navmesh);
    play_on(&mut world);
    assert!((way(&world) - 20.0).abs() < 0.1, "nothing is in the way");
    world
}

/// A wall across the way, as a cell that streams in brings it.
fn wall(world: &mut World) -> Entity {
    collider(world, DVec3::Y * 1.5, [0.25, 1.5, 9.0])
}

#[test]
fn a_tile_the_game_built_takes_in_what_streams_in_later() {
    let mut world = streaming_game();
    let wall = wall(&mut world);
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall");
    // Its cell goes: nobody asked for the ground to be built without it.
    attachments::detach_all(&mut world, wall);
    world.despawn(wall);
    play_on(&mut world);
    assert!(way(&world) > 25.0, "the tile stays as it was");
}

#[test]
fn a_saved_tile_that_is_dug_in_has_what_streamed_in_since_the_start() {
    let mut world = streaming_game();
    let builder = builder_of(&world);
    // As if the tiles came from the level's file.
    builder.lock().own.clear();
    builder.lock().left.clear();
    wall(&mut world);
    play_on(&mut world);
    assert!((way(&world) - 20.0).abs() < 0.1, "a saved tile stays");
    {
        let mut builder = builder.lock();
        let under_the_wall = std::mem::take(&mut builder.left);
        assert!(!under_the_wall.is_empty());
        builder.dug = under_the_wall;
        builder.dug_due = Some(Instant::now());
    }
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall");
}
