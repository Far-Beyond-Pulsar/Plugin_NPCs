//! NPCs on ground that is dug under them while the game runs, from a source
//! this file registers the way a terrain plugin does. The engine runs as a
//! game: nothing of the editor is linked.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::DVec3;
use npcs_plugin::npcs_component::agent::{self, Goal, Status};
use npcs_plugin::npcs_component::{NavAgentComponent, NavmeshComponent, build, navigation};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::{Name, Transform, TransformValue};
use pulsar_scenedb::{Component, Entity, World};
use pulsar_solids::{
    ChangeLog, ColumnArea, Footing, PlacedSource, Region, SolidColumns, SolidSource,
    SolidsRegistration,
};

/// Level ground at 0 m with balls dug out of it: their middles and radii.
/// `None` until it is loaded.
#[derive(Default)]
struct Field(Mutex<(Option<Vec<(DVec3, f64)>>, ChangeLog)>);

impl Field {
    fn load(&self) {
        let (now, changes) = &mut *self.0.lock().unwrap();
        *now = Some(Vec::new());
        changes.push(Region::EVERYWHERE);
    }

    fn dig(&self, at: DVec3, radius: f64) {
        let (now, changes) = &mut *self.0.lock().unwrap();
        now.as_mut().unwrap().push((at, radius));
        changes.push(Region::around(at, DVec3::splat(radius)));
    }
}

impl SolidSource for Field {
    fn columns(&self, area: &ColumnArea, out: &mut SolidColumns) -> bool {
        self.footing(area, out) == Footing::Known
    }

    fn footing(&self, area: &ColumnArea, out: &mut SolidColumns) -> Footing {
        let Some(holes) = self.0.lock().unwrap().0.clone() else {
            return Footing::Loading;
        };
        for (column, [x, z]) in area.centres() {
            let depth = |(at, radius): &(DVec3, f64)| {
                let aside = (x - at.x).hypot(z - at.z);
                at.y - (radius * radius - aside * aside).max(0.0).sqrt()
            };
            let ground = holes.iter().map(depth).fold(0.0, f64::min);
            out.add(column, f64::NEG_INFINITY, (ground * 10.0).round() / 10.0);
        }
        Footing::Known
    }

    fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
        self.0.lock().unwrap().1.since(cursor, out)
    }
}

struct FieldHere(Arc<Field>);

pulsar_world_registry::inventory::submit! {
    SolidsRegistration {
        origin: env!("CARGO_PKG_NAME"),
        name: "test.field",
        sources: |world, out| {
            out.extend(world.query::<&FieldHere>().map(|(entity, field)| PlacedSource {
                id: entity.bits(),
                source: field.0.clone(),
            }));
        },
    }
}

const FRAME: f32 = 1.0 / 60.0;

struct Game {
    world: World,
    field: Arc<Field>,
    /// The longest any frame's navigation took.
    longest: Duration,
}

impl Game {
    /// 60 m a side of it.
    fn new() -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let field = Arc::new(Field::default());
        let entity = world.spawn();
        world.insert(entity, FieldHere(field.clone()));
        let mut game = Self {
            world,
            field,
            longest: Duration::ZERO,
        };
        let size = [60.0, 20.0, 60.0];
        let navmesh = NavmeshComponent {
            size,
            ..NavmeshComponent::default()
        };
        game.object(DVec3::ZERO, navmesh);
        game
    }

    /// An object with `component` on it: both.
    fn object<T: Component>(&mut self, at: DVec3, component: T) -> (Entity, Entity) {
        let object = self.world.spawn();
        self.world.insert(object, Name("Object".into()));
        let place = TransformValue {
            position: at.to_array(),
            ..TransformValue::default()
        };
        self.world.insert(object, Transform::new(place));
        let instance =
            attachments::spawn_instance(&mut self.world, object, NewInstance::new("test"));
        let instance = instance.unwrap();
        self.world.insert(instance, component);
        (object, instance)
    }

    fn frame(&mut self) {
        let started = Instant::now();
        build::play(&mut self.world);
        agent::drive(&mut self.world, FRAME);
        let took = started.elapsed();
        self.longest = self.longest.max(took);
        std::thread::sleep(Duration::from_secs_f32(FRAME).saturating_sub(took));
    }

    fn at(&self, object: Entity) -> DVec3 {
        let transform = self.world.get::<Transform>(object).unwrap().load();
        DVec3::from_array(transform.position)
    }

    /// Frames until every tile was looked at.
    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(30);
        self.frame();
        while navigation::of(&self.world).is_none_or(|n| n.read().is_arriving()) {
            assert!(Instant::now() < until, "the navmesh never settled");
            self.frame();
        }
    }

    fn route(&self, from: DVec3, to: DVec3) -> Option<f64> {
        let navigation = navigation::of(&self.world)?;
        let route = navigation.read().route("", from, to).ok()?;
        (!route.partial).then_some(route.length)
    }
}

const WEST: DVec3 = DVec3::new(-20.0, 0.0, 0.0);
const EAST: DVec3 = DVec3::new(20.0, 0.0, 0.0);

#[test]
fn an_npc_walks_around_a_hole_dug_in_its_way() {
    let mut game = Game::new();
    let (npc, agent) = game.object(WEST, NavAgentComponent::default());
    // Sent off before there is any ground: it waits for it.
    agent::move_to(&mut game.world, agent, Goal::Point(EAST)).unwrap();
    for _ in 0..30 {
        game.frame();
    }
    assert_eq!(agent::status(&game.world, agent), Status::Moving);
    assert_eq!(game.at(npc), WEST);
    game.field.load();
    game.settle();
    assert!((game.route(WEST, EAST).unwrap() - 40.0).abs() < 0.1);

    while game.at(npc).x < -5.0 {
        game.frame();
    }
    let hole = DVec3::new(0.0, 0.0, 0.3);
    game.field.dig(hole, 3.0);
    game.longest = Duration::ZERO;
    let dug = Instant::now();
    let away = |p: DVec3| (p - hole).with_y(0.0).length();
    let turned = |game: &Game| agent::ahead(&game.world, agent).len() > 1;
    while !turned(&game) {
        assert!(dug.elapsed() < Duration::from_secs(5), "it walks on");
        game.frame();
    }
    let took = dug.elapsed();
    println!(
        "another way after {took:?}, the longest frame {:?}",
        game.longest
    );
    assert!(took < Duration::from_millis(500), "{took:?}");

    let mut closest = f64::INFINITY;
    let started = Instant::now();
    while agent::status(&game.world, agent) == Status::Moving {
        assert!(started.elapsed() < Duration::from_secs(40));
        game.frame();
        closest = closest.min(away(game.at(npc)));
    }
    assert_eq!(agent::status(&game.world, agent), Status::Arrived);
    assert!(game.at(npc).distance(EAST) < 0.5);
    assert!(closest > 3.0, "{closest} m from the middle of the hole");
}

#[test]
fn a_trench_cuts_the_way_and_digging_on_never_stops_it_being_followed() {
    let mut game = Game::new();
    game.field.load();
    game.settle();
    // Dug from one side of the level to the other, a bite every frame.
    for bite in -32..=32 {
        assert!(bite > 25 || game.route(WEST, EAST).is_some(), "at {bite}");
        game.field.dig(DVec3::new(0.0, 0.0, f64::from(bite)), 2.0);
        game.frame();
    }
    let done = Instant::now();
    while game.route(WEST, EAST).is_some() {
        assert!(done.elapsed() < Duration::from_secs(5), "a way through");
        game.frame();
    }
    println!(
        "cut after {:?}, the longest frame {:?}",
        done.elapsed(),
        game.longest
    );
}

#[test]
fn a_crowd_sent_to_one_place_is_on_its_way_at_once() {
    let mut game = Game::new();
    game.field.load();
    game.settle();
    // A trench with one way around it.
    for bite in -32..=20 {
        game.field.dig(DVec3::new(0.0, 0.0, f64::from(bite)), 2.0);
    }
    while game.route(WEST, EAST).is_none_or(|length| length < 58.0) {
        game.frame();
    }
    let crowd: Vec<_> = (0..400)
        .map(|i| {
            let at = WEST + DVec3::new(f64::from(i % 20), 0.0, f64::from(i / 20) - 20.0) * 0.8;
            game.object(at, NavAgentComponent::default()).1
        })
        .collect();
    for &agent in &crowd {
        agent::move_to(&mut game.world, agent, Goal::Point(EAST)).unwrap();
    }
    game.longest = Duration::ZERO;
    let mut frames = 0;
    let waiting = |game: &Game, agent: &&Entity| agent::ahead(&game.world, **agent).is_empty();
    while crowd.iter().any(|agent| waiting(&game, &agent)) {
        game.frame();
        frames += 1;
        assert!(frames < 120, "some wait");
    }
    println!(
        "400 on their way after {frames} frames, the longest {:?}",
        game.longest
    );
    for &agent in &crowd {
        assert_eq!(agent::status(&game.world, agent), Status::Moving);
        assert!(
            agent::ahead(&game.world, agent).len() > 1,
            "around the trench"
        );
    }
}
