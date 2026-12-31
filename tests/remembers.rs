//! What an NPC remembers is on its component as it changes, for a saved game
//! and for another server: only the values that are not as they began.

mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;
use game::{FRAME, NoScripts};
use npcs_plugin::npcs_component::controller::{self, AiControllerComponent, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use pulsar_scene_model::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::attach_value;
use serde_json::{Value as Json, json};

const FILE: &str = "Remembers.behavior";

fn think(world: &mut World) {
    controller::look(world, FRAME);
    controller::think(world, &mut NoScripts, FRAME);
}

/// What the component has after `values` were set and it decided.
fn after(world: &mut World, mind: Entity, values: &[(&str, Value)]) -> Json {
    for (name, value) in values {
        controller::remember(world, mind, (*name).into(), value.clone()).unwrap();
    }
    think(world);
    let controller = world.get::<AiControllerComponent>(mind).unwrap();
    json!(controller.remembers.values)
}

#[test]
fn only_what_is_not_as_it_began_is_kept() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remembers");
    virtual_fs::create_dir_all(&project).unwrap();
    let value = |id: &str, name: &str, of: &str, default: Json| json!({ "id": id, "name": name, "type": of, "default": default });
    let file = json!({
        "version": 1,
        "id": "tests.remembers",
        "memory": [
            value("shots", "Shots", "integer", json!(6)),
            value("name", "Name", "text", json!("Ada")),
            value("friend", "Friend", "object", Json::Null),
        ],
        "root": "wait",
        "nodes": { "wait": { "kind": "wait", "settings": { "seconds": 1000.0 } } },
    });
    virtual_fs::write_file(&project.join(FILE), file.to_string().as_bytes()).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    virtual_fs::mount_project(&project);

    let mut world = World::new();
    let mut object = |id: &str| {
        let spawn = SpawnObject::new(id).with_id(id);
        world.spawn_object(spawn).unwrap()
    };
    let (npc, friend) = (object("npc"), object("friend"));
    let controller = AiControllerComponent {
        behavior_asset: FILE.into(),
        ..AiControllerComponent::default()
    };
    let mind = attach_value(&mut world, npc, controller).unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while (world.get::<Brain>(mind)).is_none_or(|brain| brain.runner.is_none()) {
        assert!(Instant::now() < until, "it never began");
        think(&mut world);
        std::thread::sleep(Duration::from_millis(5));
    }

    let world = &mut world;
    assert_eq!(after(world, mind, &[]), json!({}));
    let shot = [("Shots", Value::Integer(5))];
    assert_eq!(after(world, mind, &shot), json!({ "Shots": 5 }));
    let met = [
        ("Friend", Value::Object(friend.bits())),
        ("Name", Value::None),
    ];
    let all = json!({ "Friend": "friend", "Name": null, "Shots": 5 });
    assert_eq!(after(world, mind, &met), all);
    // One as it began is no longer there, and the others stay.
    let again = [
        ("Shots", Value::Integer(6)),
        ("Name", Value::Text("Eve".into())),
    ];
    let left = json!({ "Friend": "friend", "Name": "Eve" });
    assert_eq!(after(world, mind, &again), left);
    let gone = [("Friend", Value::None), ("Name", Value::Text("Ada".into()))];
    assert_eq!(after(world, mind, &gone), json!({}));
}
