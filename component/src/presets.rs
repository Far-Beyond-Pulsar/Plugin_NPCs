//! NPCs that are ready to play as they are put into a level.

use pulsar_scene_model::TransformValue;
use pulsar_scene_model::attachments::NewInstance;
use pulsar_scene_model::world_ext::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{
    ComponentPayload, attach_value, component_id_for_class, place_component,
};
use serde_json::json;

use crate::route::RoutePoint;
use crate::{
    AiControllerComponent, NavAgentComponent, NavmeshComponent, NoticeableComponent,
    PatrolRouteComponent, SensesComponent,
};

/// The side of an NPC nobody gave another: against the player, and with each
/// other.
pub const NPC_TEAM: &str = "NPCs";

/// What shows a body that walks, and a stand-in for one.
const SKINNED: &str = "SkeletalMeshComponent";
const ANIMATOR: &str = "AnimationComponent";
const MESH: &str = "StaticMeshComponent";
/// The animation plugin's example person and the graph that walks it as fast
/// as it moves. Their ids are fixed (its `examples/README.md`).
const PERSON: &str = "5ce1e7a1-0000-4000-8000-0000000000a1";
const LOCOMOTION: &str = "5ce1e7a5-0000-4000-8000-000000000001";
/// The built-in meshes are 200 m wide at a scale of 1.
const PER_METRE: f32 = 0.005;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Strolls about.
    Npc,
    /// Walks a route, looks into noises and chases whom it sees.
    Guard,
}

impl Preset {
    fn name(self) -> &'static str {
        match self {
            Self::Npc => "NPC",
            Self::Guard => "Guard",
        }
    }

    /// Its behavior, in the plugin's own folder.
    fn behavior(self) -> &'static str {
        match self {
            Self::Npc => "plugins/NPCs/behaviors/Wander.behavior",
            Self::Guard => "plugins/NPCs/behaviors/Guard.behavior",
        }
    }
}

/// Put one into the level at `at`, with a body to see it by, and a navmesh
/// when the level has none. Returns the ids of what was added, the NPC first.
pub fn add(world: &mut World, preset: Preset, at: [f64; 3]) -> Result<Vec<String>, String> {
    let has_navmesh = world.query::<&NavmeshComponent>().next().is_some();
    let place = TransformValue {
        position: at,
        ..TransformValue::default()
    };
    let npc = object(world, preset.name(), place, None)?;
    let mut added = vec![npc];
    let put = |error: pulsar_world_registry::AttachError| error.to_string();
    if preset == Preset::Guard {
        attach_value(world, npc, square(4.0)).map_err(put)?;
    }
    attach_value(world, npc, NavAgentComponent::default()).map_err(put)?;
    attach_value(world, npc, SensesComponent::default()).map_err(put)?;
    let noticeable = NoticeableComponent {
        team: NPC_TEAM.into(),
        ..NoticeableComponent::default()
    };
    attach_value(world, npc, noticeable).map_err(put)?;
    let controller = AiControllerComponent {
        behavior_asset: preset.behavior().into(),
        ..AiControllerComponent::default()
    };
    attach_value(world, npc, controller).map_err(put)?;

    let has = |class: &str| component_id_for_class(class).is_some();
    if has(SKINNED) && has(ANIMATOR) {
        // Clips look along +z, an NPC along -z.
        let place = TransformValue {
            rotation: [0.0, 180.0, 0.0],
            ..TransformValue::default()
        };
        let body = object(world, "Body", place, Some(npc))?;
        let mesh = json!({ "mesh": PERSON });
        let animator = json!({ "animation_graph": LOCOMOTION, "playing": true });
        for (class, shown) in [(SKINNED, mesh), (ANIMATOR, animator)] {
            let shown = ComponentPayload::Json(shown);
            place_component(world, body, NewInstance::new(class), shown).map_err(put)?;
        }
        added.push(body);
    } else if has(MESH) {
        let body = ("Body", "SM_Cylinder", [0.0, 0.9, 0.0], [0.7, 1.8, 0.7]);
        // Which way it looks.
        let face = ("Face", "SM_Cube", [0.0, 1.55, -0.35], [0.4, 0.15, 0.15]);
        for (name, mesh, position, size) in [body, face] {
            let place = TransformValue {
                position,
                scale: size.map(|metres: f32| metres * PER_METRE),
                ..TransformValue::default()
            };
            let part = object(world, name, place, Some(npc))?;
            let mesh = json!({ "mesh_asset": format!("meshes/primitives/{mesh}.fbx") });
            let shown = ComponentPayload::Json(mesh);
            place_component(world, part, NewInstance::new(MESH), shown).map_err(put)?;
            added.push(part);
        }
    }
    if !has_navmesh {
        let place = TransformValue {
            position: at,
            ..TransformValue::default()
        };
        let navmesh = object(world, "Navmesh", place, None)?;
        attach_value(world, navmesh, NavmeshComponent::of_level()).map_err(put)?;
        added.push(navmesh);
    }
    let ids = added.into_iter();
    Ok(ids
        .filter_map(|object| world.stable_id_of(object).map(str::to_owned))
        .collect())
}

fn object(
    world: &mut World,
    name: &str,
    transform: TransformValue,
    parent: Option<Entity>,
) -> Result<Entity, String> {
    let spawn = SpawnObject {
        parent,
        transform,
        ..SpawnObject::new(name)
    };
    world.spawn_object(spawn).map_err(|error| error.to_string())
}

/// A round of a square before the NPC, `side` metres a side.
fn square(side: f32) -> PatrolRouteComponent {
    let corners = [[0.0, 0.0], [0.0, -side], [side, -side], [side, 0.0]];
    PatrolRouteComponent {
        points: corners
            .map(|[x, z]| RoutePoint {
                position: [x, 0.0, z],
                wait: 1.5,
            })
            .into(),
        ..PatrolRouteComponent::default()
    }
}
