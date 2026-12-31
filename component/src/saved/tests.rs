use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use engine_backend::scene::level_streaming::sources;
use glam::{DVec3, Vec3};
use npcs_nav::build::{self, Solid, Under};
use npcs_nav::file::{self, BuiltTile};
use npcs_nav::{Body, Grid};
use parking_lot::RwLock;
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::components::{Transform, TransformValue};
use pulsar_scenedb::SharedChangeTracker;

use super::*;
use crate::agent::{Goal, NAV_AGENT_CLASS_NAME, Status};
use crate::build::{play, tests::collider};
use crate::components::{NAVMESH_CLASS_NAME, NavmeshComponent};
use crate::types::NavTypes;

/// The range the tests' levels stream with, metres: small ones are enough.
const RANGE: f64 = 64.0;

fn kind() -> (String, Body, Grid) {
    let types = NavTypes::default();
    let body = &types.bodies[0];
    (body.name.clone(), body.body(), Grid::of(&body.body(), 1.0))
}

/// A tile of flat floor. It is the same wherever it lies.
fn floor() -> Tile {
    let (_, body, grid) = kind();
    let size = grid.tile_size() as f32;
    let at = |x: f32, z: f32| Vec3::new(x * size, 0.0, z * size);
    let floor = Solid {
        origin: DVec3::ZERO,
        vertices: vec![at(-2.0, -2.0), at(-2.0, 3.0), at(3.0, 3.0), at(3.0, -2.0)],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        filled: false,
    };
    let all = DVec3::splat(1.0e6);
    let key = TileKey { x: 0, z: 0 };
    let within = [(-all, all)];
    build::tile(&body, &grid, key, [&floor], Under::default(), &[], &within)
        .expect("the floor builds")
        .expect("one walks on it")
}

/// A saved level: floor `half` tiles to each side, but where `is_hole`.
struct Level {
    path: PathBuf,
    half: i32,
}

impl Level {
    fn new(half: i32, is_hole: impl Fn(i32, i32) -> bool) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir();
        static CONTEXT: std::sync::Once = std::sync::Once::new();
        CONTEXT.call_once(|| engine_state::EngineContext::new().set_global());
        engine_state::set_project_path(root.to_string_lossy().into_owned());
        let path = root.join(format!(
            "npcs-saved-{}-{number}.navmesh",
            std::process::id()
        ));
        let (name, body, _) = kind();
        let floor = floor();
        let tiles = (-half..half)
            .flat_map(|x| (-half..half).map(move |z| (x, z)))
            .map(|(x, z)| BuiltTile {
                key: TileKey { x, z },
                stamp: 1,
                tile: (!is_hole(x, z)).then(|| floor.clone()),
            })
            .collect();
        let built = file::Built {
            name,
            body,
            detail: 1.0,
            tiles,
        };
        engine_fs::virtual_fs::save_file(&path, &file::write(&[built]))
            .expect("the file is written");
        Self { path, half }
    }

    /// A packaged game on this level.
    fn open(&self, viewer: DVec3) -> Game {
        self.open_as(viewer, true)
    }

    /// A game on this level: a packaged one, or one played in the editor. The
    /// tests are built with the editor's parts and without them.
    fn open_as(&self, viewer: DVec3, is_packaged: bool) -> Game {
        let mut game = self.edit(viewer);
        let navigation = crate::navigation::follow_as(&mut game.world, true);
        let navigation = navigation.expect("the level has a navmesh");
        navigation.write().trusts_saved = is_packaged;
        game
    }

    /// The editor's look at this level, not played.
    fn edit(&self, viewer: DVec3) -> Game {
        let mut world = World::new();
        world.attach_change_tracker(SharedChangeTracker::new());
        world.set_asset_focus(viewer.to_array());
        let size = (self.half as f64 * kind().2.tile_size() * 2.0) as f32;
        let navmesh = NavmeshComponent {
            size: [size, 10.0, size],
            tiles_asset: self.path.to_string_lossy().into_owned().into(),
            ..NavmeshComponent::default()
        };
        object(&mut world, DVec3::ZERO, NAVMESH_CLASS_NAME, navmesh);
        Game { world, small: 0 }
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        let _ = engine_fs::virtual_fs::delete_path(&self.path);
    }
}

fn object<T: pulsar_scenedb::Component>(
    world: &mut World,
    at: DVec3,
    class: &str,
    component: T,
) -> (Entity, Entity) {
    let object = world.spawn();
    let pose = TransformValue {
        position: at.to_array(),
        ..TransformValue::default()
    };
    world.insert(object, Transform::new(pose));
    let instance = attachments::spawn_instance(world, object, NewInstance::new(class));
    let instance = instance.expect("the object was just made");
    world.insert(instance, component);
    (object, instance)
}

struct Game {
    world: World,
    /// Of a level that takes no more, every tile is loaded.
    small: u64,
}

impl Game {
    fn navigation(&self) -> Arc<RwLock<Navigation>> {
        crate::navigation::of(&self.world).expect("the level has a navmesh")
    }

    fn frame(&mut self) {
        play(&mut self.world);
        if let Some(navigation) = crate::navigation::of(&self.world)
            && let Some(saved) = &mut navigation.write().saved
        {
            saved.range = RANGE;
            saved.small = self.small;
        }
        agent::drive(&mut self.world, 0.1);
        std::thread::sleep(Duration::from_millis(1));
    }

    /// Play until nothing is loading, cut or left to drop.
    fn settle(&mut self) {
        let began = Instant::now();
        let mut calm = 0;
        // Longer than the NPCs are left unlooked at.
        let mut since = Instant::now();
        while calm < 3 || since.elapsed() < LOOK_AGAIN * 2 {
            assert!(began.elapsed() < Duration::from_secs(60), "it settles");
            self.frame();
            let navigation = self.navigation();
            let navigation = navigation.read();
            let idle = navigation.saved.as_ref().is_some_and(|saved| saved.idle);
            if idle && !navigation.is_settling() && !navigation.is_reading() {
                calm += 1;
            } else {
                calm = 0;
                since = Instant::now();
            }
        }
    }

    fn view_from(&mut self, at: DVec3) {
        self.world.set_asset_focus(at.to_array());
    }

    /// Bytes of the tiles in memory, and of the meshes made of them.
    fn bytes(&self) -> (u64, usize) {
        let navigation = self.navigation();
        let navigation = navigation.read();
        let saved = navigation.saved.as_ref().expect("it streams");
        (saved.grid.memory(TILES), navigation.bytes())
    }

    fn has(&self, key: TileKey) -> bool {
        self.navigation().read().bodies[0].built.contains_key(&key)
    }

    fn way(&self, from: DVec3, to: DVec3) -> Option<Vec<DVec3>> {
        let route = self.navigation().read().route("", from, to).ok()?;
        (!route.partial).then(|| route.points.iter().map(|at| at.point).collect())
    }

    fn npc(&mut self, at: DVec3) -> (Entity, Entity) {
        let agent = NavAgentComponent {
            walk_speed: 40.0,
            run_speed: 40.0,
            acceleration: 400.0,
            ..NavAgentComponent::default()
        };
        object(&mut self.world, at, NAV_AGENT_CLASS_NAME, agent)
    }

    fn at(&self, object: Entity) -> DVec3 {
        let matrix = world_matrix_of(&self.world, object).expect("it is there");
        matrix.w_axis.truncate()
    }

    /// Play until the agent has arrived or given up.
    fn walk(&mut self, agent: Entity) -> Status {
        let began = Instant::now();
        loop {
            assert!(began.elapsed() < Duration::from_secs(90), "it ends");
            self.frame();
            let status = agent::status(&self.world, agent);
            if status != Status::Moving {
                return status;
            }
        }
    }
}

fn key_at(at: DVec3) -> TileKey {
    let grid = kind().2;
    TileKey::at(&grid, grid.to_map(at))
}

const FAR_OFF: DVec3 = DVec3::new(5000.0, 0.0, 5000.0);

#[test]
fn tiles_in_memory_do_not_grow_with_the_level_and_stay_under_the_limit() {
    let mut measured = Vec::new();
    for half in [16, 32] {
        let level = Level::new(half, |_, _| false);
        let mut game = level.open(DVec3::ZERO);
        game.settle();
        let (tiles, meshes) = game.bytes();
        println!(
            "{0} x {0} tiles: {tiles} bytes of tiles, {meshes} of meshes",
            half * 2
        );
        assert!(game.has(key_at(DVec3::X * 50.0)));
        measured.push((tiles, meshes));

        // Half of that is all it may take now.
        let limit = tiles / 2;
        game.navigation().write().saved.as_mut().unwrap().limit = limit;
        for _ in 0..20 {
            game.frame();
        }
        game.settle();
        let (bound, _) = game.bytes();
        println!("with a limit of {limit} bytes: {bound}");
        assert!(bound <= limit, "{bound} > {limit}");
        assert!(game.navigation().read().saved.as_ref().unwrap().full);
        assert!(game.has(key_at(DVec3::ZERO)), "the nearest stay");
    }
    let [small, large] = measured[..] else {
        panic!("two levels")
    };
    assert!(large.0 * 5 <= small.0 * 6, "{small:?} {large:?}");
    assert!(large.1 * 5 <= small.1 * 6, "{small:?} {large:?}");
}

#[test]
fn a_small_level_has_all_of_its_tiles() {
    let level = Level::new(16, |_, _| false);
    let far = key_at(DVec3::X * -120.0);
    let mut game = level.open(DVec3::X * 1000.0);
    game.settle();
    assert!(!game.has(far), "nobody is near");
    game.small = super::SMALL;
    for _ in 0..20 {
        game.frame();
    }
    std::thread::sleep(LOOK_AGAIN);
    game.settle();
    assert!(game.has(far) && game.has(key_at(DVec3::X * 120.0)));
}

#[test]
fn tiles_go_when_the_viewer_leaves_and_an_npc_keeps_those_around_it() {
    let level = Level::new(32, |_, _| false);
    let home = DVec3::new(-200.0, 0.0, 0.0);
    let there = DVec3::new(150.0, 0.0, 0.0);
    let mut game = level.open(home);
    let (npc, agent) = game.npc(there);
    game.settle();
    assert!(game.has(key_at(home)) && game.has(key_at(there)));
    assert!(!game.has(key_at(DVec3::ZERO)), "nobody is there");

    game.view_from(FAR_OFF);
    game.settle();
    assert!(!game.has(key_at(home)), "the viewer left");
    assert!(
        game.has(key_at(there + DVec3::Z * 80.0)),
        "the NPC is there"
    );
    let goal = there + DVec3::new(30.0, 0.0, 60.0);
    agent::move_to(&mut game.world, agent, Goal::Point(goal)).unwrap();
    assert_eq!(game.walk(agent), Status::Arrived);
    assert!(game.at(npc).distance(goal) < 1.0);
}

#[test]
fn a_way_across_tiles_that_are_out_arrives() {
    let level = Level::new(32, |_, _| false);
    let from = DVec3::new(-200.0, 0.0, 0.0);
    let to = DVec3::new(200.0, 0.0, 30.0);
    let mut game = level.open(FAR_OFF);
    let (npc, agent) = game.npc(from);
    game.settle();
    assert!(!game.has(key_at(to)));
    agent::move_to(&mut game.world, agent, Goal::Point(to)).unwrap();
    assert_eq!(game.walk(agent), Status::Arrived);
    assert!(game.at(npc).distance(to) < 1.0);
}

/// A wall along x = 0 with its only door far to one side: the straight way is a
/// dead end.
#[test]
fn a_way_round_that_leads_far_aside_is_found_and_no_way_is_told_apart() {
    let door = 26;
    let level = Level::new(32, move |x, z| {
        let wall = x == 0 && z < door;
        // A place nobody gets to.
        let ring = (x - 20).abs().max((z + 20).abs()) == 2;
        wall || ring
    });
    let side = kind().2.tile_size();
    let from = DVec3::new(-30.0, 0.0, -100.0);
    let to = DVec3::new(30.0, 0.0, -100.0);
    assert!(
        f64::from(door) * side - from.z > 250.0,
        "the door is far aside"
    );
    let mut game = level.open(FAR_OFF);
    let (npc, agent) = game.npc(from);
    game.settle();
    agent::move_to(&mut game.world, agent, Goal::Point(to)).unwrap();
    assert_eq!(game.walk(agent), Status::Arrived, "at {}", game.at(npc));
    assert!(game.at(npc).distance(to) < 1.0);

    let shut = DVec3::new(20.5 * side, 0.0, -19.5 * side);
    agent::move_to(&mut game.world, agent, Goal::Point(shut)).unwrap();
    assert!(matches!(game.walk(agent), Status::Failed(_)));
}

#[test]
fn a_tile_that_play_built_is_not_replaced_by_the_saved_one() {
    let level = Level::new(16, |_, _| false);
    let mut game = level.open(DVec3::ZERO);
    game.settle();
    let (dug, other) = (key_at(DVec3::X * 10.0), key_at(DVec3::Z * 10.0));
    let hole = Built {
        stamp: 999,
        tile: None,
    };
    game.navigation().write().set_built(0, dug, hole);
    game.settle();
    game.view_from(FAR_OFF);
    game.settle();
    assert!(!game.has(other) && game.has(dug));
    game.view_from(DVec3::ZERO);
    game.settle();
    assert!(game.has(other));
    let navigation = game.navigation();
    let navigation = navigation.read();
    let kept = &navigation.bodies[0].built[&dug];
    assert!(kept.stamp == 999 && kept.tile.is_none());
}

#[test]
fn a_damaged_tile_is_left_out_and_the_rest_works() {
    let level = Level::new(8, |_, _| false);
    let bad = TileKey { x: 2, z: 0 };
    let mut bytes = engine_fs::virtual_fs::read_file(&level.path).unwrap();
    let listed = file::table(&mut &bytes[..]).unwrap();
    let entry = listed[0].tiles.iter().find(|entry| entry.key == bad);
    let at = entry.unwrap().at.clone();
    bytes[at.start as usize..at.end as usize].fill(0xff);
    engine_fs::virtual_fs::save_file(&level.path, &bytes).unwrap();

    let mut game = level.open(DVec3::ZERO);
    game.settle();
    assert!(!game.has(bad) && game.has(TileKey { x: 3, z: 0 }));
    let side = kind().2.tile_size();
    let beyond = DVec3::new(3.5 * side, 0.0, 0.5 * side);
    assert!(game.way(DVec3::new(1.0, 0.0, 1.0), beyond).is_some());
}

#[test]
fn near_the_viewer_the_ways_are_those_of_the_whole_level() {
    let level = Level::new(32, |x, z| (x == 2 && z < 3) || (x == -3 && z > -4));
    let mut game = level.open(DVec3::ZERO);
    game.settle();
    let mut editor = level.edit(DVec3::ZERO);
    let began = Instant::now();
    loop {
        assert!(began.elapsed() < Duration::from_secs(60));
        let navigation = crate::navigation::follow(&mut editor.world).unwrap();
        let navigation = navigation.read();
        if !navigation.is_reading() && !navigation.is_settling() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        editor.navigation().read().saved.is_none(),
        "the editor has all"
    );
    assert!(editor.has(key_at(DVec3::X * 230.0)));
    assert!(!game.has(key_at(DVec3::X * 230.0)));
    for (from, to) in [((1.0, 1.0), (40.0, 5.0)), ((-40.0, -20.0), (35.0, 10.0))] {
        let from = DVec3::new(from.0, 0.0, from.1);
        let to = DVec3::new(to.0, 0.0, to.1);
        let streamed = game.way(from, to);
        assert!(streamed.is_some());
        assert_eq!(streamed, editor.way(from, to));
    }
}

#[test]
fn a_teleport_waits_for_the_tiles_where_it_goes() {
    let level = Level::new(32, |_, _| false);
    let there = DVec3::new(180.0, 0.0, 180.0);
    let mut game = level.open(FAR_OFF);
    game.settle();
    let source = StreamingSource::at(there.to_array());
    let id = sources::add(&game.world, source);
    // As the game's tick does.
    sources::collect(&game.world, vec![StreamingSource::at(FAR_OFF.to_array())]);
    assert!(!is_ready(&game.world, &source));
    game.settle();
    assert!(is_ready(&game.world, &source));
    assert!(game.has(key_at(there)));
    sources::remove(&game.world, id);
}

/// What the level's colliders say of a tile that is out is not looked at: the
/// saved tile is all there is of it.
#[test]
fn a_tile_that_is_out_is_not_built_from_the_colliders() {
    let level = Level::new(32, |_, _| false);
    let there = DVec3::new(180.0, 0.0, 180.0);
    let mut game = level.open(DVec3::ZERO);
    collider(&mut game.world, there, [1.0, 1.0, 1.0]);
    game.settle();
    for _ in 0..100 {
        game.frame();
    }
    assert!(!game.has(key_at(there)));
}

/// The levels here have no colliders, so their saved floor is out of date. A
/// packaged game walks on it; Play in the editor builds the tiles again.
#[test]
fn only_play_in_the_editor_compares_saved_tiles_with_the_colliders() {
    let level = Level::new(16, |_, _| false);
    for is_packaged in [true, false] {
        let mut game = level.open_as(DVec3::ZERO, is_packaged);
        game.settle();
        let way = game.way(DVec3::X * -10.0, DVec3::X * 10.0);
        assert_eq!(way.is_some(), is_packaged);
    }
}
