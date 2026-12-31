use engine_backend::scene::content::{Content, ContentRegistration};
use engine_backend::scene::pick::PickRegistration;
use engine_class_derive::{engine_class, world_component};
use pulsar_gravity::{GravityRegistration, Well};
use pulsar_liquids::{Basin, Liquid, LiquidsRegistration, Pool, Surface};
use pulsar_scene_model::attachments::NewInstance;
use pulsar_scene_model::components::{StableId, TransformValue};
use pulsar_scenedb::{AssetViewer, Component, SharedChangeTracker};
use pulsar_solids::absent;

use npcs_nav::tile::Tile;

use super::*;
use crate::agent::{Goal, Status};
use crate::open::{Movement, State};

/// Stands for the physics plugin's, which is not linked here: under the names
/// that one is saved with, and the names of its shapes.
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
    pub shape: String,
    #[property]
    pub half_extents: [f32; 3],
}

#[world_component]
impl ColliderComponent {}

// This test binary links no plugin root that would register it.
#[cfg(test)]
pulsar_world_registry::submit_world_component!(ColliderComponent);

/// Something an object shows: a sheet 3 m high along Z, from here to there.
#[derive(Clone, Copy)]
struct Sheet(f32, f32);

pulsar_plugins::inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "npcs.test_sheet",
        shape: |_, _| None,
        hit: None,
        triangles: Some(|world, wanted, visit| {
            for (instance, &Sheet(from, to)) in world.query::<&Sheet>() {
                let Some(object) = attachments::owner_of(world, instance) else {
                    continue;
                };
                let at = |y: f32, z: f32| Vec3::new(0.1, y, z);
                let low = [at(0.0, from), at(3.0, from), at(3.0, to)];
                let high = [at(0.0, from), at(3.0, to), at(0.0, to)];
                if wanted(object) && !(visit(object, low) && visit(object, high)) {
                    return;
                }
            }
        }),
        sub_objects: None,
    }
}

/// Something of which it is not known yet what it shows, until it is nothing.
struct Loading(bool);

pulsar_plugins::inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "npcs.test_loading",
        shape: |_, _| None,
        hit: None,
        triangles: Some(|_, _, _| {}),
        sub_objects: None,
    }
}

pulsar_plugins::inventory::submit! {
    ContentRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "npcs.test_loading",
        of: |world, object| {
            let all = attachments::instances(world, object);
            let mut all = all.iter().filter_map(|&one| world.get::<Loading>(one));
            if all.any(|loading| loading.0) {
                Content::Arriving
            } else {
                Content::There(Vec::new())
            }
        },
    }
}

/// Everything there is by now has loaded, and it is time to look.
fn load(world: &mut World, builder: &mut NavmeshBuilder) {
    let loading: Vec<Entity> = world.query::<&Loading>().map(|(one, _)| one).collect();
    for one in loading {
        world.insert(one, Loading(false));
    }
    builder.look_again = Some((Instant::now(), LOOK_AGAIN));
}

/// An object that pulls, with ground this far from its middle, metres.
struct Ball(f64);

pulsar_plugins::inventory::submit! {
    GravityRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "npcs.test_ball",
        wells: |world, wells| {
            for (object, &Ball(radius)) in world.query::<&Ball>() {
                let Some(at) = solids::placed(world, object) else {
                    continue;
                };
                wells.push(Well {
                    object,
                    centre: at.w_axis.truncate(),
                    radius,
                    pull: 9.81,
                    reach: radius * 4.0,
                });
            }
        },
    }
}

/// A liquid that lies still.
struct Pond(Pool);

pulsar_plugins::inventory::submit! {
    LiquidsRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "npcs.test_pond",
        liquids: |world, out| {
            out.still.extend(world.query::<&Pond>().map(|(_, pond)| pond.0));
        },
    }
}

fn world() -> World {
    let mut world = World::new();
    world.attach_change_tracker(SharedChangeTracker::new());
    world
}

/// An object at `at` with `component` of the class `class` on it: both.
pub(crate) fn object<T: Component>(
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

pub(crate) fn collider(world: &mut World, at: DVec3, half_extents: [f32; 3]) -> Entity {
    let shape = "Box".to_owned();
    let collider = ColliderComponent {
        shape,
        half_extents,
    };
    object(world, at, COLLIDER, collider).0
}

/// An object whose collider is made of what it and those under it show.
fn house(world: &mut World, at: DVec3) -> Entity {
    let collider = ColliderComponent {
        shape: "TriangleMesh".to_owned(),
        ..ColliderComponent::default()
    };
    object(world, at, COLLIDER, collider).0
}

/// An object under `house` that shows nothing yet.
fn part_of_house(world: &mut World, house: Entity) -> Entity {
    let part = world.spawn();
    move_to(world, part, DVec3::ZERO);
    world.insert(part, Parent(house));
    // As every object of a level: who asks what is under the house finds it.
    world.insert(part, StableId(format!("part_{part:?}")));
    part
}

fn give(world: &mut World, object: Entity, sheet: Sheet) {
    attach(world, object, "Sheet", sheet);
}

fn attach<T: Component>(world: &mut World, object: Entity, class: &str, component: T) {
    let instance = attachments::spawn_instance(world, object, NewInstance::new(class));
    world.insert(instance.expect("the object is alive"), component);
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
    for x in [10.3, 0.1, 5.0, -7.7, 100_000.3] {
        let mut world = world();
        let at = DVec3::new(x, 0.0, 0.0);
        let near = (at / FIT_STEP).round() * FIT_STEP;
        let navmesh = saved_with(at, LOW + near, HIGH + near);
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

/// The box ends where the object may reach. That side is back when the object is.
#[test]
fn a_navmesh_that_is_dragged_away_and_back_has_its_box_again() {
    let mut world = world();
    let low = DVec3::new(-1024.0, -8.0, -64.0);
    let navmesh = saved_with(DVec3::ZERO, low, HIGH);
    let (home, instance) = object(&mut world, DVec3::ZERO, "NavmeshComponent", navmesh);
    let mut builder = NavmeshBuilder {
        absent: Arc::from([FAR_REGION]),
        ..NavmeshBuilder::default()
    };
    for (x, long) in [(0.0, 1120.0), (200.0, 928.0), (0.0, 1120.0)] {
        move_to(&mut world, home, DVec3::X * x);
        builder.fit(&mut world);
        assert_eq!(size(&world, instance), [long, 16.0, 160.0], "at {x}");
    }
}

/// The box stays while a collider in it has no shape yet, and no longer.
#[test]
fn a_box_does_not_shrink_while_a_mesh_may_be_loading() {
    let mut world = world();
    let side = DVec3::new(128.0, 8.0, 128.0);
    let navmesh = saved_with(DVec3::ZERO, -side, side);
    let (_, instance) = object(&mut world, DVec3::ZERO, "NavmeshComponent", navmesh);
    collider(&mut world, DVec3::Y * -0.5, [20.0, 0.5, 20.0]);
    let house = house(&mut world, DVec3::X * 100.0);
    attach(&mut world, house, "Loading", Loading(true));
    let mut builder = NavmeshBuilder::default();
    settle(&mut builder, &mut world);
    assert_eq!(size(&world, instance), [256.0, 16.0, 256.0]);
    // It shows nothing after all.
    load(&mut world, &mut builder);
    settle(&mut builder, &mut world);
    assert_eq!(size(&world, instance), [64.0, 16.0, 64.0]);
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
pub(crate) fn streaming_game() -> World {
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
    // A neighbour comes, flat enough to walk over: the tile is built without
    // the wall, until that is back.
    collider(&mut world, DVec3::ZERO, [0.5, 0.01, 0.5]);
    play_on(&mut world);
    assert!(way(&world) < 21.0, "the wall is out");
    self::wall(&mut world);
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall again");
}

/// Every walking tile there is now, with what was built for it.
fn walking_tiles(world: &World) -> HashMap<(usize, TileKey), Option<Arc<Tile>>> {
    let navigation = navigation::of(world).expect("the level has a navmesh");
    let navigation = navigation.read();
    let bodies = navigation.bodies.iter().enumerate();
    let tiles = bodies.flat_map(|(body, of)| {
        let built = of.built.iter();
        built.map(move |(&key, built)| ((body, key), built.tile.clone()))
    });
    tiles.collect()
}

/// A collider that comes, and one that is switched off, build the tiles that it
/// reaches and no other.
#[test]
fn a_collider_that_changes_leaves_the_tiles_it_does_not_reach_as_they_are() {
    let mut world = streaming_game();
    let builder = builder_of(&world);
    let (at, half) = (DVec3::new(12.0, 0.5, 12.0), DVec3::splat(0.5));
    // Whether the box of the collider is in what a tile is built from.
    let is_reached = |world: &World, (body, key): (usize, TileKey)| {
        let navigation = navigation::of(world).expect("the level has a navmesh");
        let grid = navigation.read().bodies[body].kind().grid();
        let (from, to) = build::reach(&grid, key);
        let (low, high) = (at - half, at + half);
        from.x <= high.x && to.x >= low.x && from.y <= high.z && to.y >= low.z
    };
    // What a change builds: only tiles that the collider reaches.
    let change = |world: &mut World, what: &dyn Fn(&mut World)| {
        let before = walking_tiles(world);
        let built = builder.lock().built();
        what(world);
        play_on(world);
        let after = walking_tiles(world);
        assert_eq!(after.len(), before.len());
        let mut changed = 0;
        let mut untouched = 0;
        for (&tile, now) in &after {
            let is_same = match (&before[&tile], now) {
                (Some(then), Some(now)) => Arc::ptr_eq(then, now),
                (then, now) => then.is_none() && now.is_none(),
            };
            changed += u64::from(!is_same);
            if !is_reached(world, tile) {
                untouched += 1;
                assert!(is_same, "{tile:?} was built again");
            }
        }
        assert!(changed > 0, "nothing was built");
        assert!(untouched > changed, "{untouched} left, {changed} built");
        assert_eq!(builder.lock().built() - built, changed);
    };
    let added = std::cell::Cell::new(None);
    change(&mut world, &|world| {
        added.set(Some(collider(world, at, half.as_vec3().to_array())));
    });
    let added = added.get().expect("it was made");
    change(&mut world, &|world| {
        let instance = attachments::instances(world, added)[0];
        attachments::set_enabled(world, instance, false);
    });
}

/// A ship's wall leaves with its cell, the ship goes on, and the wall comes back
/// where that is now: none is left where it was.
#[test]
fn what_left_with_a_ship_that_moved_is_no_longer_in_the_way() {
    let mut world = streaming_game();
    let ship = world.spawn();
    move_to(&mut world, ship, DVec3::ZERO);
    world.insert(ship, RigidFrame);
    let wall = wall(&mut world);
    world.insert(wall, Parent(ship));
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall");
    move_to(&mut world, ship, DVec3::Y * 100.0);
    attachments::detach_all(&mut world, wall);
    world.despawn(wall);
    play_on(&mut world);
    assert!(way(&world) < 21.0, "it is gone");
}

/// A wall that was read again where the ship went is where it was read last.
#[test]
fn a_wall_is_left_behind_only_where_it_was_read_last() {
    let mut world = streaming_game();
    let ship = world.spawn();
    move_to(&mut world, ship, DVec3::ZERO);
    world.insert(ship, RigidFrame);
    let wall = wall(&mut world);
    world.insert(wall, Parent(ship));
    play_on(&mut world);
    let is_left_behind = |world: &World| {
        let builder = builder_of(world);
        let builder = builder.lock();
        let known = builder.known.values().find(|known| known.owner == wall);
        known.unwrap().is_left_behind(world, &builder.planets)
    };
    assert!(!is_left_behind(&world));
    move_to(&mut world, ship, DVec3::Y * 100.0);
    assert!(is_left_behind(&world), "the ship went on");
    let instance = attachments::instances(&world, wall)[0];
    builder_of(&world).lock().changed.insert(instance);
    builder_of(&world).lock().due = Some(Instant::now());
    play_on(&mut world);
    assert!(!is_left_behind(&world), "it was read where the ship is now");
    move_to(&mut world, ship, DVec3::ZERO);
    assert!(is_left_behind(&world), "the ship came back");
}

/// A house in a ship shows its meshes some time after it was read. It is where
/// the ship was when they were taken.
#[test]
fn a_house_that_shows_late_is_where_it_was_taken() {
    let mut world = streaming_game();
    let ship = world.spawn();
    move_to(&mut world, ship, DVec3::ZERO);
    world.insert(ship, RigidFrame);
    let house = house(&mut world, DVec3::ZERO);
    world.insert(house, Parent(ship));
    play_on(&mut world);
    move_to(&mut world, ship, DVec3::Y * 100.0);
    let builder = builder_of(&world);
    let is_left_behind = |world: &World| {
        let builder = builder.lock();
        let known = builder.known.values().find(|known| known.owner == house);
        known.unwrap().is_left_behind(world, &builder.planets)
    };
    assert!(is_left_behind(&world), "the ship went on");
    give(&mut world, house, Sheet(-9.0, 9.0));
    builder.lock().look_again = Some((Instant::now(), LOOK_AGAIN));
    play_on(&mut world);
    assert!(!is_left_behind(&world), "it was taken where the ship is");
}

/// The planet goes on while the meshes of a house on it load: the house is where
/// it stands on the planet.
#[test]
fn a_house_on_a_planet_that_moves_stands_where_it_was_built() {
    let mut world = world();
    let planet = world.spawn();
    move_to(&mut world, planet, DVec3::ZERO);
    world.insert(planet, Ball(100.0));
    let house = house(&mut world, DVec3::Y * 100.0);
    world.insert(house, Parent(planet));
    let mut builder = NavmeshBuilder::default();
    builder.planets = Planets::follow(&world, &builder.planets);
    let instance = attachments::instances(&world, house)[0];
    let placed = solids::placed(&world, house).unwrap();
    let (on, at) = on_ground(&builder.planets, placed);
    assert_eq!(on, Some(planet));
    let known = Known {
        collider: solids::read(&world, instance).unwrap(),
        scale: Vec3::ONE,
        owner: house,
        placed,
        frame: None,
        planet: on,
        at,
        shown: None,
        file: None,
        arrives: true,
        solid: None,
        is_carried: false,
    };
    builder.known.insert(instance, known);
    move_to(&mut world, planet, DVec3::X * 50.0);
    builder.planets = Planets::follow(&world, &builder.planets);
    give(&mut world, house, Sheet(-1.0, 1.0));
    builder.to_show.insert(instance);
    let mut remake = HashSet::new();
    builder.take_shown(&world, 1, &mut remake);
    assert!(remake.contains(&instance));
    let known = builder.known.get_mut(&instance).unwrap();
    known.make();
    let (_, low, high) = known.bounds().expect("it shows a sheet");
    let is_near = |a: DVec3, b: DVec3| a.distance(b) < 0.5;
    assert!(is_near(low, DVec3::new(0.1, 100.0, -1.0)), "{low}");
    assert!(is_near(high, DVec3::new(0.1, 103.0, 1.0)), "{high}");
}

/// A job that ends without a word of a tile, which panicked, leaves nobody waiting
/// for that tile.
#[test]
fn nobody_waits_for_a_tile_that_panicked() {
    let world = streaming_game();
    let builder = builder_of(&world);
    let mut builder = builder.lock();
    let key = TileKey { x: 0, z: 0 };
    let (_, results) = channel();
    builder.newest.insert((0, key), 7);
    builder.newest.insert((0, TileKey { x: 1, z: 0 }), 8);
    builder.running = Some(Running {
        number: 7,
        results: Mutex::new(results),
    });
    let navigation = navigation::of(&world).expect("the level has a navmesh");
    builder.take_results(&navigation);
    assert!(builder.running.is_none());
    let left: Vec<u64> = builder.newest.values().copied().collect();
    assert_eq!(left, [8], "a later job still builds its own");
}

/// What stands still on a planet that turns is in the same place, though its
/// numbers are not the same to the last bit.
#[test]
fn a_planet_that_turns_leaves_nothing_behind() {
    let mut world = World::new();
    let planet = Some(world.spawn());
    let at = |by: f64| DMat4::from_translation(DVec3::new(50.0 + by, 0.0, 0.0));
    assert!(is_same_place(&(planet, at(1e-6)), &(planet, at(0.0))));
    assert!(!is_same_place(&(planet, at(0.1)), &(planet, at(0.0))));
    assert!(!is_same_place(&(None, at(0.0)), &(planet, at(0.0))));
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

/// A cell gives its objects their components over several ticks, a house before
/// its parts.
#[test]
fn a_house_has_the_parts_that_came_after_it_was_read() {
    let mut world = streaming_game();
    let house = house(&mut world, DVec3::ZERO);
    let [near, far] = [(); 2].map(|()| part_of_house(&mut world, house));
    give(&mut world, near, Sheet(-9.0, -5.0));
    play_on(&mut world);
    assert!(way(&world) < 21.0, "past the part that is there");
    give(&mut world, far, Sheet(-5.0, 9.0));
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around both");
}

/// The parts that are there first are no house to walk around.
#[test]
fn a_house_is_taken_whole() {
    let mut world = streaming_game();
    let house = house(&mut world, DVec3::ZERO);
    give(&mut world, house, Sheet(-9.0, 9.0));
    let door = part_of_house(&mut world, house);
    attach(&mut world, door, "Loading", Loading(true));
    let builder = builder_of(&world);
    // Tiles are not held back for meshes.
    builder.lock().hold = Some(Instant::now());
    play_on(&mut world);
    assert!(way(&world) < 21.0, "its door is loading");
    load(&mut world, &mut builder.lock());
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the house");
}

#[test]
fn a_game_reads_a_cell_that_arrives_some_at_a_time() {
    let mut world = streaming_game();
    let builder = builder_of(&world);
    for n in 0..2 * READ_AT_ONCE {
        let at = DVec3::new(n as f64, 0.0, 15.0);
        let house = house(&mut world, at);
        give(&mut world, house, Sheet(0.0, 1.0));
    }
    let count = |of: fn(&Known) -> bool| {
        let builder = builder.lock();
        builder.known.values().filter(|known| of(known)).count()
    };
    // One tick notices them, the next reads some.
    play(&mut world);
    hurry(&mut builder.lock());
    play(&mut world);
    assert_eq!(count(|_| true), 1 + READ_AT_ONCE, "with the floor");
    assert_eq!(count(|known| known.shown.is_some()), SHOW_AT_ONCE);
    play_on(&mut world);
    assert_eq!(count(|known| known.shown.is_some()), 2 * READ_AT_ONCE);
}

#[test]
fn what_shows_nothing_is_looked_at_again_soon_when_something_arrives() {
    let mut world = streaming_game();
    let _house = house(&mut world, DVec3::ZERO);
    play_on(&mut world);
    let builder = builder_of(&world);
    let mut builder = builder.lock();
    // A scan for something else before it is time changes nothing.
    let later = (Instant::now() + LONGEST_WAIT, LONGEST_WAIT);
    builder.look_again = Some(later);
    builder.wait_for_meshes(false);
    assert_eq!(builder.look_again, Some(later));
    builder.wait_for_meshes(true);
    let (soon, wait) = builder.look_again.expect("it still shows nothing");
    assert!(wait == LOOK_AGAIN && soon < later.0);
    // Cells that arrive one after the other do not put it off.
    builder.wait_for_meshes(true);
    let again = builder.look_again.expect("it still shows nothing");
    assert!(again.0 <= soon.max(Instant::now() + LOOK_AGAIN / 2));
    // It is time, and still nothing.
    builder.look_again = Some((Instant::now(), LOOK_AGAIN));
    builder.wait_for_meshes(false);
    let (_, wait) = builder.look_again.expect("it still shows nothing");
    assert_eq!(wait, LOOK_AGAIN * 2);
}

/// Only what is asked for is read, and a collider under another keeps its own.
#[test]
fn an_object_shows_what_is_under_it_but_for_the_colliders_there() {
    let mut world = world();
    let [outer, other] = [(); 2].map(|()| house(&mut world, DVec3::ZERO));
    let inner = house(&mut world, DVec3::ZERO);
    world.insert(inner, Parent(outer));
    world.insert(inner, StableId("inner".to_owned()));
    give(&mut world, outer, Sheet(0.0, 1.0));
    give(&mut world, inner, Sheet(1.0, 2.0));
    give(&mut world, other, Sheet(2.0, 3.0));
    let owners = HashSet::from([outer, inner, other]);
    let shown = solids::shown(&world, &owners, outer, DMat4::IDENTITY);
    let reaches = shown.iter().flatten().map(|corner| corner.z);
    assert_eq!(reaches.fold(0.0, f32::max), 1.0);
}

/// The same game once all of the level is there.
fn whole_game() -> World {
    let mut world = streaming_game();
    absent::set(&world, &[]);
    play_on(&mut world);
    world
}

/// In the middle of [`wall`].
const IN_THE_WALL: DVec3 = DVec3::new(0.0, 1.5, 0.0);

/// Someone in the air beside the way, before anything is in it.
fn bird(world: &mut World) -> Entity {
    let bird = take_off(world);
    assert!(is_open(world, IN_THE_WALL), "nothing is there yet");
    bird
}

fn take_off(world: &mut World) -> Entity {
    let bird = NavAgentComponent {
        movement: Movement::Flying,
        ..NavAgentComponent::default()
    };
    let at = DVec3::new(-5.0, 4.0, 0.0);
    let (bird, _) = object(world, at, "NavAgentComponent", bird);
    fly_on(world);
    bird
}

/// The game's frames until the open space is built, too.
fn fly_on(world: &mut World) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        play_on(world);
        if is_open_built(world) {
            return;
        }
        assert!(Instant::now() < until, "open space was never built");
        std::thread::yield_now();
    }
}

/// Whether there is open space, all of it built.
fn is_open_built(world: &World) -> bool {
    let navigation = navigation::of(world).expect("the level has a navmesh");
    let navigation = navigation.read();
    let mut tiles = navigation.open.iter().flat_map(|open| open.tiles.values());
    let is_built = tiles.all(|tile| matches!(tile.state, State::Built(_)));
    is_built && !navigation.open.is_empty()
}

/// Whether someone in the air fits there.
fn is_open(world: &World, at: DVec3) -> bool {
    let navigation = navigation::of(world).expect("the level has a navmesh");
    let is_open = navigation.read().open[0].space.is_open(at);
    is_open.expect("it is near the bird")
}

fn remove(world: &mut World, object: Entity) {
    attachments::detach_all(world, object);
    world.despawn(object);
}

#[test]
fn a_wall_that_streams_is_in_the_way_of_who_walks_and_who_flies() {
    let mut world = streaming_game();
    bird(&mut world);
    let first = wall(&mut world);
    fly_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall");
    assert!(!is_open(&world, IN_THE_WALL));
    // Its cell goes: the walking tile stays as it was, open space does not.
    remove(&mut world, first);
    fly_on(&mut world);
    assert!(way(&world) > 25.0, "the tile stays as it was");
    assert!(is_open(&world, IN_THE_WALL), "the wall is out");
    let second = wall(&mut world);
    fly_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall again");
    assert!(!is_open(&world, IN_THE_WALL), "the wall is back");
    // Switched off it is out of the way of both.
    let instance = attachments::instances(&world, second)[0];
    attachments::set_enabled(&mut world, instance, false);
    fly_on(&mut world);
    assert!(way(&world) < 21.0, "through where it was");
    assert!(is_open(&world, IN_THE_WALL));
}

#[test]
fn a_wall_that_comes_to_a_whole_level_is_only_in_the_way_of_who_flies() {
    let mut world = whole_game();
    bird(&mut world);
    let first = wall(&mut world);
    fly_on(&mut world);
    assert!(way(&world) < 21.0, "the navmesh is as it was");
    assert!(!is_open(&world, IN_THE_WALL));
    // It is read once, not in every scan from now on.
    play(&mut world);
    assert!(builder_of(&world).lock().due.is_none());
    remove(&mut world, first);
    fly_on(&mut world);
    assert!(is_open(&world, IN_THE_WALL), "it is gone");
    // From when the level streams it is in the way of both.
    wall(&mut world);
    fly_on(&mut world);
    assert!(way(&world) < 21.0, "the navmesh is still as it was");
    absent::set(&world, &[Area::EVERYWHERE]);
    fly_on(&mut world);
    assert!(way(&world) > 25.0, "around the wall");
    assert!(!is_open(&world, IN_THE_WALL));
}

/// More than a game reads in one tick, and all of it counts the same.
#[test]
fn open_space_has_all_of_what_comes_at_once() {
    for streams in [true, false] {
        let mut world = if streams {
            streaming_game()
        } else {
            whole_game()
        };
        bird(&mut world);
        let posts = (0..2 * READ_AT_ONCE)
            .map(|n| DVec3::new(0.0, 1.5, n as f64 * 0.6 - 9.3))
            .collect::<Vec<_>>();
        for &post in &posts {
            collider(&mut world, post, [0.25, 1.5, 0.3]);
        }
        fly_on(&mut world);
        let is_around = way(&world) > 25.0;
        assert_eq!(is_around, streams, "the navmesh follows what streams");
        for post in posts {
            assert!(!is_open(&world, post), "{post}, streams: {streams}");
        }
    }
}

#[test]
fn open_space_has_the_parts_of_a_house_that_come_after_it() {
    let mut world = whole_game();
    bird(&mut world);
    let house = house(&mut world, DVec3::ZERO);
    let part = part_of_house(&mut world, house);
    give(&mut world, house, Sheet(-9.0, -5.0));
    fly_on(&mut world);
    assert!(is_open(&world, IN_THE_WALL), "past the part that is there");
    give(&mut world, part, Sheet(-5.0, 9.0));
    fly_on(&mut world);
    assert!(!is_open(&world, IN_THE_WALL));
    assert!(way(&world) < 21.0, "the navmesh is as it was");
}

/// While more comes than a game reads, open space has what was read so far.
#[test]
fn open_space_does_not_wait_for_the_last_of_what_comes() {
    let mut world = streaming_game();
    bird(&mut world);
    for n in 0..3 * READ_AT_ONCE {
        let at = DVec3::new(0.0, 1.5, n as f64 * 0.4 - 9.4);
        collider(&mut world, at, [0.25, 1.5, 0.2]);
    }
    let builder = builder_of(&world);
    // One tick notices them, the next reads some.
    play(&mut world);
    hurry(&mut builder.lock());
    play(&mut world);
    {
        let mut builder = builder.lock();
        assert!(!builder.touched.is_empty(), "it waits for the rest");
        let untold = builder.untold.as_mut();
        *untold.expect("open space was not told") -= LONGEST_UNTOLD;
    }
    play(&mut world);
    {
        let mut builder = builder.lock();
        assert!(builder.touched.is_empty(), "open space was told");
        // The rest is not read any more.
        builder.due = Some(Instant::now() + Duration::from_secs(3600));
    }
    let until = Instant::now() + Duration::from_secs(60);
    while !is_open_built(&world) {
        assert!(Instant::now() < until, "open space was never built");
        play(&mut world);
        std::thread::yield_now();
    }
    let builder = builder.lock();
    assert_eq!(builder.changed.len(), READ_AT_ONCE);
    assert_eq!(builder.known.len(), 1 + 2 * READ_AT_ONCE, "with the floor");
    for known in builder.known.values() {
        let (_, low, high) = known.bounds().expect("a box has a shape");
        let middle = (low + high) * 0.5;
        assert!(!is_open(&world, middle), "{middle}");
    }
}

#[test]
fn the_first_in_the_air_finds_what_came_before_it() {
    let mut world = streaming_game();
    wall(&mut world);
    play_on(&mut world);
    take_off(&mut world);
    assert!(!is_open(&world, IN_THE_WALL));
}

/// Open space stays for a while when the last has left it, and is kept right.
#[test]
fn what_comes_while_nobody_flies_is_in_the_way_of_the_next() {
    for streams in [true, false] {
        let mut world = if streams {
            streaming_game()
        } else {
            whole_game()
        };
        let first = bird(&mut world);
        remove(&mut world, first);
        play(&mut world);
        let navigation = navigation::of(&world).expect("the level has a navmesh");
        assert!(!navigation.read().open.is_empty(), "it is still there");
        wall(&mut world);
        play_on(&mut world);
        take_off(&mut world);
        assert!(!is_open(&world, IN_THE_WALL), "streams: {streams}");
    }
}

/// The threads that build a game's tiles have the water there is by then, and
/// what streamed in.
#[test]
fn a_saved_tile_that_is_flooded_has_the_water_and_the_wall() {
    let mut world = streaming_game();
    let builder = builder_of(&world);
    // As if the tiles came from the level's file.
    builder.lock().own.clear();
    builder.lock().left.clear();
    wall(&mut world);
    play_on(&mut world);
    assert!(way(&world) < 21.0, "a saved tile stays");
    let pond = world.spawn();
    let basin = Basin {
        middle: DVec3::ZERO,
        rotation: glam::DQuat::IDENTITY,
        half: DVec3::new(30.0, 1.0, 30.0),
    };
    let pool = Pool {
        object: pond,
        liquid: Liquid::named("brine"),
        surface: Surface::Flat(2.0),
        basin: Some(basin),
        flow: DVec3::ZERO,
        density: 1000.0,
    };
    world.insert(pond, Pond(pool));
    let is_swum = |world: &World| {
        let navigation = navigation::of(world).expect("the level has a navmesh");
        let navigation = navigation.read();
        let body = navigation.body("").expect("there is a body");
        let place = body.nearest(DVec3::X * -10.0, 1.0, 2.0);
        body.is_swum(place.expect("there is ground or water"))
    };
    // Liquids are looked at now and then.
    let until = Instant::now() + Duration::from_secs(60);
    while !is_swum(&world) {
        assert!(Instant::now() < until, "nobody swims there");
        play_on(&mut world);
    }
    assert!(way(&world) > 25.0, "around the wall");
}

/// A cell may bring a crate's collider in one tick and its body in the next.
#[test]
fn a_crate_whose_body_comes_after_it_is_no_wall() {
    let mut world = streaming_game();
    let wall = wall(&mut world);
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around it while it stands still");
    // The physics plugin is not linked here: one that is not known moves.
    attach(&mut world, wall, "RigidBodyComponent", Loading(false));
    play_on(&mut world);
    assert!(way(&world) < 21.0, "physics moves it");
}

/// A game reads some in one tick and the rest in the next, and an object may be
/// read before one under it that has a collider of its own.
#[test]
fn a_house_read_after_the_one_around_it_takes_its_part() {
    let mut world = streaming_game();
    let outer = house(&mut world, DVec3::ZERO);
    give(&mut world, outer, Sheet(0.0, 1.0));
    let inner = house(&mut world, DVec3::ZERO);
    world.insert(inner, Parent(outer));
    world.insert(inner, StableId("inner".to_owned()));
    give(&mut world, inner, Sheet(1.0, 2.0));
    play(&mut world);
    let builder = builder_of(&world);
    let sheets = |object: Entity| {
        let builder = builder.lock();
        let known = builder.known.values().find(|known| known.owner == object);
        let shown = known.and_then(|known| known.shown.clone());
        shown.map_or(0, |shown| shown.len() / 2)
    };
    for (object, wanted) in [(outer, [2, 0]), (inner, [1, 1])] {
        {
            let mut builder = builder.lock();
            builder.changed = HashSet::from([attachments::instances(&world, object)[0]]);
            builder.due = Some(Instant::now());
        }
        play(&mut world);
        assert_eq!([sheets(outer), sheets(inner)], wanted);
    }
}

/// A saved tile has the house that is still loading, so it is not built again
/// without it.
#[test]
fn a_saved_tile_waits_for_what_it_has_already() {
    let mut world = streaming_game();
    let make = |world: &mut World, is_loading: bool| {
        let house = house(world, DVec3::ZERO);
        world.insert(house, StableId("house".to_owned()));
        give(world, house, Sheet(-9.0, 9.0));
        attach(world, house, "Loading", Loading(is_loading));
        house
    };
    let house = make(&mut world, false);
    play_on(&mut world);
    assert!(way(&world) > 25.0, "around the house");
    remove(&mut world, house);
    play_on(&mut world);
    let builder = builder_of(&world);
    // As if the tiles came from the level's file.
    builder.lock().own.clear();
    builder.lock().hold = Some(Instant::now());
    let navigation = navigation::of(&world).expect("the level has a navmesh");
    let built = navigation.read().bodies[0].built.clone();
    builder.lock().left = built.into_keys().map(|key| (0, key)).collect();
    let before = builder.lock().built();
    make(&mut world, true);
    absent::set(&world, &[]);
    play_on(&mut world);
    assert!(!builder.lock().later.is_empty(), "they wait for it");
    load(&mut world, &mut builder.lock());
    play_on(&mut world);
    assert!(builder.lock().later.is_empty());
    assert_eq!(builder.lock().built(), before, "they were right");
    assert!(way(&world) > 25.0);
}

const WEST: DVec3 = DVec3::new(-10.0, 0.0, 0.0);
const EAST: DVec3 = DVec3::new(10.0, 0.0, 0.0);

/// The floor of one half of [`streaming_game`]'s ground, west or east.
fn half_floor(world: &mut World, side: f64) -> Entity {
    collider(world, DVec3::new(10.0 * side, -0.5, 0.0), [10.0, 0.5, 20.0])
}

/// A level that streams, with a floor in the west and none in the east yet.
fn half_streamed_game() -> World {
    let mut world = world();
    absent::set(&world, &[Area::EVERYWHERE]);
    half_floor(&mut world, -1.0);
    let navmesh = NavmeshComponent {
        size: [40.0, 10.0, 40.0],
        ..NavmeshComponent::default()
    };
    object(&mut world, DVec3::ZERO, "NavmeshComponent", navmesh);
    play_on(&mut world);
    world
}

fn walker_at(world: &mut World, at: DVec3) -> (Entity, Entity) {
    let agent = NavAgentComponent {
        avoids_others: false,
        ..NavAgentComponent::default()
    };
    object(world, at, "NavAgentComponent", agent)
}

fn position_of(world: &World, object: Entity) -> DVec3 {
    let transform = world.get::<Transform>(object).expect("it is somewhere");
    DVec3::from_array(transform.load().position)
}

/// So many that those far from a viewer move in fewer steps walk from where
/// the level is into a part that has streamed out. Its tiles stay as they were
/// built, so they go on over them and arrive, though no collider is there.
#[test]
fn npcs_at_a_reduced_rate_walk_on_into_a_region_that_streamed_out() {
    const FRAME: f32 = 1.0 / 60.0;
    let mut world = half_streamed_game();
    let east = half_floor(&mut world, 1.0);
    play_on(&mut world);
    assert!((way(&world) - 20.0).abs() < 0.1, "both halves are there");
    let tiles = walking_tile_count(&world);
    // Its cell goes.
    remove(&mut world, east);
    let (min, max) = ([0.5, -20.0], [20.0, 20.0]);
    absent::set(&world, &[Area { min, max }]);
    play_on(&mut world);
    assert_eq!(walking_tile_count(&world), tiles);

    let walkers: Vec<(Entity, Entity, DVec3)> = (0..5)
        .map(|n| {
            let beside = DVec3::Z * f64::from(n - 2) * 2.0;
            let (object, agent) = walker_at(&mut world, WEST + beside);
            agent::move_to(&mut world, agent, Goal::Point(EAST + beside)).unwrap();
            (object, agent, EAST + beside)
        })
        .collect();
    // As many again as make those that are far move less often. They stand.
    for n in 0..500 {
        let at = DVec3::new(f64::from(n % 20) - 19.5, 0.0, f64::from(n / 20) - 12.0);
        let (_, agent) = walker_at(&mut world, at);
        agent::move_to(&mut world, agent, Goal::Point(at)).unwrap();
        agent::stop(&mut world, agent);
    }
    world.set_asset_viewer(AssetViewer {
        eye: [-3000.0, 2.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        tan_half_fov: [1.0, 1.0],
    });
    let (mut frames, mut moves) = (0, 0);
    let mut before = position_of(&world, walkers[0].0);
    while walkers
        .iter()
        .any(|&(_, agent, _)| agent::status(&world, agent) == Status::Moving)
    {
        play(&mut world);
        agent::drive(&mut world, FRAME);
        let now = position_of(&world, walkers[0].0);
        moves += u32::from(now != before);
        before = now;
        frames += 1;
        assert!(frames < 3600, "somebody never arrives");
    }
    assert!(moves * 5 < frames, "{moves} steps in {frames} frames");
    for &(object, agent, to) in &walkers {
        assert_eq!(agent::status(&world, agent), Status::Arrived);
        let at = position_of(&world, object);
        assert!(at.distance(to) < 1.0, "{at}, sent to {to}");
    }
}

fn walking_tile_count(world: &World) -> usize {
    let navigation = navigation::of(world).expect("the level has a navmesh");
    let navigation = navigation.read();
    let built = navigation
        .bodies
        .iter()
        .flat_map(|body| body.built.values());
    built.filter(|built| built.tile.is_some()).count()
}

/// The limit: ground that was never there while the game ran, and that nobody
/// saved a navmesh of, cannot be walked to until it streams in.
#[test]
fn a_region_that_never_streamed_in_cannot_be_walked_to() {
    const FRAME: f32 = 1.0 / 60.0;
    let mut world = half_streamed_game();
    let (object, agent) = walker_at(&mut world, WEST);
    agent::move_to(&mut world, agent, Goal::Point(EAST)).unwrap();
    for _ in 0..60 {
        agent::drive(&mut world, FRAME);
    }
    let status = agent::status(&world, agent);
    assert!(matches!(status, Status::Failed(_)), "{status:?}");
    assert!(position_of(&world, object).distance(WEST) < 0.1);

    half_floor(&mut world, 1.0);
    play_on(&mut world);
    agent::move_to(&mut world, agent, Goal::Point(EAST)).unwrap();
    for _ in 0..1200 {
        agent::drive(&mut world, FRAME);
    }
    assert_eq!(agent::status(&world, agent), Status::Arrived);
}
