//! A game without a window for the tests: ground that a source of this file's
//! own makes, registered the way a terrain plugin does. Nothing of the editor
//! is linked.

// Not every test uses all of it.
#![allow(dead_code)]

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::scene::game_hooks::ScriptHost;
use glam::DVec3;
use npcs_plugin::npcs_component::{NavmeshComponent, agent, build, navigation};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::{Name, Transform, TransformValue};
use pulsar_scenedb::{Component, Entity, World};
use pulsar_solids::{
    ChangeLog, ColumnArea, Footing, Met, PlacedSource, Placement, Ray, Region, SolidColumns,
    SolidSource, SolidsRegistration,
};
use pulsar_world_registry::pulsar_script_vm::Value as ScriptValue;

/// Level ground at 0 m with balls dug out of it: their middles and radii.
/// `None` until it is loaded.
#[derive(Default)]
pub struct Field {
    now: Mutex<(Option<Vec<(DVec3, f64)>>, ChangeLog)>,
    /// Blocks 3 m high: their corners.
    walls: Vec<[f64; 4]>,
    /// The next job that asks for the ground panics.
    pub breaks: AtomicBool,
}

impl Field {
    pub fn load(&self) {
        let (now, changes) = &mut *self.now.lock().unwrap();
        *now = Some(Vec::new());
        changes.push(Region::EVERYWHERE);
    }

    pub fn dig(&self, at: DVec3, radius: f64) {
        let (now, changes) = &mut *self.now.lock().unwrap();
        now.as_mut().unwrap().push((at, radius));
        changes.push(Region::around(at, DVec3::splat(radius)));
    }
}

impl SolidSource for Field {
    fn columns(&self, area: &ColumnArea, out: &mut SolidColumns) -> bool {
        self.footing(area, out) == Footing::Known
    }

    fn footing(&self, area: &ColumnArea, out: &mut SolidColumns) -> Footing {
        let Some(holes) = self.now.lock().unwrap().0.clone() else {
            return Footing::Loading;
        };
        if !area.is_empty() && self.breaks.swap(false, Ordering::Relaxed) {
            panic!("the ground breaks");
        }
        for (column, [x, z]) in area.centres() {
            let depth = |(at, radius): &(DVec3, f64)| {
                let aside = (x - at.x).hypot(z - at.z);
                (aside < *radius).then(|| at.y - (radius * radius - aside * aside).sqrt())
            };
            let ground = holes.iter().filter_map(depth).fold(0.0, f64::min);
            let walled = |[low_x, low_z, high_x, high_z]: &[f64; 4]| {
                (*low_x..*high_x).contains(&x) && (*low_z..*high_z).contains(&z)
            };
            let ground = if self.walls.iter().any(walled) {
                3.0
            } else {
                ground
            };
            out.add(column, f64::NEG_INFINITY, (ground * 10.0).round() / 10.0);
        }
        Footing::Known
    }

    fn frame(&self) -> Option<Placement> {
        Some(Placement::IDENTITY)
    }

    /// Straight down, which is all that is asked of it here.
    fn raycast(&self, ray: &Ray) -> Option<Met> {
        let area = ColumnArea {
            min: [ray.from.x - 0.005, ray.from.z - 0.005],
            cell: 0.01,
            size: [1; 2],
        };
        let mut solid = SolidColumns::default();
        let is_there = ray.way.y < -0.99 && self.columns(&area, &mut solid);
        let mut top = None;
        solid.solid(area.len(), |all| {
            top = all.iter().map(|it| it.top).reduce(f64::max)
        });
        let distance = (ray.from.y - top.filter(|_| is_there)?).max(0.0);
        (distance <= ray.reach).then_some(Met {
            distance,
            normal: DVec3::Y,
        })
    }

    fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
        self.now.lock().unwrap().1.since(cursor, out)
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
                of: None,
                source: field.0.clone(),
            }));
        },
    }
}

/// For behaviors without task graphs: there are no scripts to run.
pub struct NoScripts;

impl ScriptHost for NoScripts {
    fn load(&mut self, _: &[u8], _: &Path) -> Result<(), String> {
        Ok(())
    }

    fn start(
        &mut self,
        _: &mut World,
        _: &str,
        _: &str,
        _: Entity,
        _: &[(String, ScriptValue)],
    ) -> Result<(), String> {
        Err("no scripts in this game".into())
    }

    fn call(&mut self, _: &mut World, _: &str, _: &str) {}

    fn read(&self, _: &str, _: &str) -> Option<ScriptValue> {
        None
    }

    fn has_failed(&self, _: &str) -> bool {
        false
    }

    fn end(&mut self, _: &mut World, _: &str) {}
}

pub const FRAME: f32 = 1.0 / 60.0;

pub struct Game {
    pub world: World,
    pub field: Arc<Field>,
    /// The longest any frame's navigation took.
    pub longest: Duration,
}

impl Game {
    /// `side` metres a side of it, with `walls`.
    pub fn new(side: f32, walls: &[[f64; 4]]) -> Self {
        let mut game = Self::with_walls(walls);
        let size = [side, 20.0, side];
        let navmesh = NavmeshComponent {
            size,
            ..NavmeshComponent::default()
        };
        game.object(DVec3::ZERO, navmesh);
        game
    }

    /// The ground alone, for a level that brings its own navmesh.
    pub fn without_navmesh() -> Self {
        Self::with_walls(&[])
    }

    /// The ground and `walls`, with no navmesh.
    pub fn with_walls(walls: &[[f64; 4]]) -> Self {
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let field = Arc::new(Field {
            walls: walls.to_vec(),
            ..Field::default()
        });
        let entity = world.spawn();
        world.insert(entity, FieldHere(field.clone()));
        Self {
            world,
            field,
            longest: Duration::ZERO,
        }
    }

    /// An object with `component` on it: both.
    pub fn object<T: Component>(&mut self, at: DVec3, component: T) -> (Entity, Entity) {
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

    pub fn frame(&mut self) {
        let started = Instant::now();
        self.step();
        let took = started.elapsed();
        self.longest = self.longest.max(took);
        std::thread::sleep(Duration::from_secs_f32(FRAME).saturating_sub(took));
    }

    /// A frame without waiting for the next.
    pub fn step(&mut self) {
        build::play(&mut self.world);
        agent::drive(&mut self.world, FRAME);
    }

    pub fn at(&self, object: Entity) -> DVec3 {
        let transform = self.world.get::<Transform>(object).unwrap().load();
        DVec3::from_array(transform.position)
    }

    /// Frames until every tile was looked at.
    pub fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(30);
        self.frame();
        while navigation::of(&self.world).is_none_or(|n| n.read().is_arriving()) {
            assert!(Instant::now() < until, "the navmesh never settled");
            self.frame();
        }
    }

    pub fn route(&self, from: DVec3, to: DVec3) -> Option<f64> {
        let navigation = navigation::of(&self.world)?;
        let route = navigation.read().route("", from, to).ok()?;
        (!route.partial).then_some(route.length)
    }
}
