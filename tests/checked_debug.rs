//! What an assistant asks of an NPC it debugs: nothing is done unless all of
//! it can be, and the answer says what cannot.

mod game;

use std::path::Path;
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;
use game::{FRAME, NoScripts};
use npcs_plugin::npcs_component::controller::{self, AiControllerComponent, Brain};
use npcs_plugin::npcs_component::watch::{self, Act, Debugging};
use pulsar_scene_model::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::World;
use pulsar_world_registry::attach_value;
use serde_json::json;

const FILE: &str = "Debugged.behavior";

#[test]
fn nothing_is_done_unless_all_of_it_can_be() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join("checked_debug");
    virtual_fs::create_dir_all(&project).unwrap();
    let file = json!({
        "version": 1,
        "id": "tests.checked_debug",
        "memory": [{ "id": "shots", "name": "Shots", "type": "integer", "default": 6 }],
        "root": "wait",
        "nodes": { "wait": { "kind": "wait", "settings": { "seconds": 1000.0 } } },
    });
    virtual_fs::write_file(&project.join(FILE), file.to_string().as_bytes()).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    virtual_fs::mount_project(&project);

    let mut world = World::new();
    let npc = world
        .spawn_object(SpawnObject::new("npc").with_id("npc"))
        .unwrap();
    let controller = AiControllerComponent {
        behavior_asset: FILE.into(),
        ..AiControllerComponent::default()
    };
    let mind = attach_value(&mut world, npc, controller).unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while (world.get::<Brain>(mind)).is_none_or(|brain| brain.runner.is_none()) {
        assert!(Instant::now() < until, "it never began");
        controller::look(&mut world, FRAME);
        controller::think(&mut world, &mut NoScripts, FRAME);
        std::thread::sleep(Duration::from_millis(5));
    }

    let world = &mut world;
    let set = |value: &str, text: &str| Act::Set {
        value: value.into(),
        text: text.into(),
    };
    let asked = |breakpoints: &[&str], acts: Vec<Act>| Debugging {
        breakpoints: breakpoints.iter().map(|&card| card.into()).collect(),
        acts,
    };
    let shots = |world: &mut World| watch::look(world, "npc").unwrap().memory[0].2.clone();
    let began = shots(world);

    let refused = [
        ("nobody", asked(&[], Vec::new()), "nobody"),
        ("npc", asked(&["gone"], vec![set("shots", "1")]), "gone"),
        (
            "npc",
            asked(&[], vec![set("shots", "1"), set("ammo", "1")]),
            "ammo",
        ),
        ("npc", asked(&[], vec![set("shots", "many")]), "many"),
    ];
    for (id, asked, said) in refused {
        let why = watch::checked_debug(world, id, &asked).unwrap_err();
        assert!(why.contains(said), "{why}");
        assert_eq!(shots(world), began, "nothing was written: {why}");
    }

    let thoughts = watch::checked_debug(world, "npc", &asked(&["wait"], vec![set("shots", "2")]));
    assert_eq!(thoughts.unwrap().memory[0].2, "2");
}
