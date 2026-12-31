//! NPCs destroyed while they look for a way or are at a task leave nothing
//! behind: no mind, no component, no spot or role held.

#![allow(clippy::disallowed_methods)]

mod game;

use std::time::{Duration, Instant};

use game::{FRAME, Game, NoScripts};
use glam::DVec3;
use npcs_plugin::npcs_component::claims::{self, What};
use npcs_plugin::npcs_component::controller::{self, Brain};
use npcs_plugin::npcs_component::npcs_behavior::tree::Value;
use npcs_plugin::npcs_component::{
    ActivitySpotComponent, AiControllerComponent, NavAgentComponent, SquadComponent, budget,
};
use pulsar_scene_model::SceneWorldExt;
use pulsar_scene_model::attachments::{self, ComponentMeta, NewInstance};
use pulsar_scenedb::{Component, Entity};
use serde_json::json;

const WORKERS: usize = 6;

/// One of the squad takes the lead; all of them take a bench and stay on it.
fn behavior() -> String {
    json!({
        "version": 1, "root": "top",
        "memory": [{ "id": "r", "name": "Role", "type": "text", "default": "none" }],
        "nodes": {
            "top": { "kind": "selector", "children": ["begin", "work"] },
            "begin": { "kind": "sequence", "children": ["lead", "leads"],
                "conditions": [{ "value": "r", "is": "equal", "than": "none" }] },
            "lead": { "kind": "take_role", "settings": { "role": "leader" } },
            "leads": { "kind": "set_value", "settings": { "value": "r", "to": "leader" } },
            "work": { "kind": "use_spot",
                "settings": { "kind": "bench", "range": 100.0, "stay": 1000.0, "speed": "run" } }
        }
    })
    .to_string()
}

fn attach<T: Component>(game: &mut Game, object: Entity, component: T) {
    let instance =
        attachments::spawn_instance(&mut game.world, object, NewInstance::new("test")).unwrap();
    game.world.insert(instance, component);
}

fn frame(game: &mut Game) {
    game.frame();
    controller::look(&game.world, FRAME);
    controller::think(&mut game.world, &mut NoScripts, FRAME);
}

fn until(game: &mut Game, what: &str, holds: impl Fn(&Game) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !holds(game) {
        assert!(Instant::now() < end, "{what}: not within 30 s");
        frame(game);
    }
}

fn minds(game: &Game) -> usize {
    let brains = game.world.query::<&Brain>();
    brains.filter(|(_, brain)| brain.runner.is_some()).count()
}

fn leaders(game: &Game) -> usize {
    let lead = Value::Text("leader".into());
    let brains = game.world.query::<&Brain>();
    brains
        .filter_map(|(_, brain)| {
            let runner = brain.runner.as_ref()?;
            Some(runner.memory()[runner.slot("Role")?] == lead)
        })
        .filter(|&leads| leads)
        .count()
}

/// How many of the `spots` someone holds.
fn held(game: &Game, spots: &[Entity]) -> usize {
    let is_held =
        |&&spot: &&Entity| claims::held_by_others(&game.world, (What::Spot, spot.bits()), spot) > 0;
    spots.iter().filter(is_held).count()
}

fn components(game: &Game) -> usize {
    game.world.query::<&ComponentMeta>().count()
}

fn workers(game: &mut Game) -> Vec<Entity> {
    (0..WORKERS)
        .map(|n| {
            let at = DVec3::new(-20.0, 0.0, n as f64 * 2.0 - 5.0);
            let (object, _) = game.object(at, NavAgentComponent::default());
            let mind = AiControllerComponent {
                behavior_asset: "worker.behavior".into(),
                ..AiControllerComponent::default()
            };
            attach(game, object, mind);
            let squad = SquadComponent {
                squad: "crew".into(),
                ..SquadComponent::default()
            };
            attach(game, object, squad);
            object
        })
        .collect()
}

#[test]
fn npcs_destroyed_mid_search_and_mid_task_leave_nothing_behind() {
    budget::take_the_time_it_needs();
    let project = std::env::temp_dir().join(format!("npc_churn_{}", std::process::id()));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("worker.behavior"), behavior()).unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.to_string_lossy().into_owned());
    engine_fs::virtual_fs::mount_project(&project);

    let mut game = Game::new(48.0, &[]);
    game.field.load();
    game.settle();
    let spots: Vec<Entity> = (0..WORKERS)
        .map(|n| {
            let at = DVec3::new(20.0, 0.0, n as f64 * 3.0 - 7.5);
            let spot = ActivitySpotComponent {
                kind: "bench".into(),
                holds: 1,
            };
            game.object(at, spot).0
        })
        .collect();
    let before = components(&game);

    // Destroyed the frame they begin, a few frames on while ways are looked
    // for, and on their way.
    for (round, frames) in [0, 1, 2, 5, 30, 120, 0, 3].into_iter().enumerate() {
        let all = workers(&mut game);
        until(&mut game, "they decide", |game| minds(game) == WORKERS);
        for _ in 0..frames {
            frame(&mut game);
        }
        if frames >= 30 {
            assert_eq!(
                held(&game, &spots),
                WORKERS,
                "round {round}: all have a bench"
            );
            assert_eq!(leaders(&game), 1, "round {round}");
        }
        for worker in all {
            game.world.despawn_tree(worker);
        }
        frame(&mut game);
        assert_eq!(game.world.query::<&Brain>().count(), 0, "round {round}");
        assert_eq!(components(&game), before, "round {round}");
        assert_eq!(held(&game, &spots), 0, "round {round}");
    }

    // Those who come after find every bench and the lead free.
    let all = workers(&mut game);
    until(&mut game, "a bench each and a leader", |game| {
        held(game, &spots) == WORKERS && leaders(game) == 1
    });
    until(&mut game, "they get there", |game| {
        all.iter().all(|&worker| {
            let at = game.at(worker);
            spots.iter().any(|&spot| at.distance(game.at(spot)) < 1.0)
        })
    });
    engine_fs::virtual_fs::unmount_project(&project);
    let _ = std::fs::remove_dir_all(&project);
}
