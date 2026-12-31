//! What the NPC plugin registers for a game (and the editor): every runtime
//! contribution, grouped by the engine seam it plugs into.

use std::ops::ControlFlow;

use engine_backend::scene::game_hooks::{
    AssetChangedRegistration, ScriptPhaseRegistration, TickPhaseRegistration,
};
use engine_backend::scene::level_streaming::sources::AreaReadyRegistration;
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use engine_backend::services::game_line::GameQuestionRegistration;
use npcs_component::{
    ActivitySpotComponent, AiControllerComponent, AttitudesComponent, DayClockComponent,
    NavAgentComponent, NavAreaComponent, NavLinkComponent, NavmeshComponent, NoticeableComponent,
    NpcGroupComponent, PatrolRouteComponent, ScheduleComponent, SensesComponent, SpawnerComponent,
    SpotSearchComponent, SquadComponent, agent, build as navmesh, controller, group, navigation,
    saved, schedule, senses, spawner, watch,
};
use pulsar_class::replication::SharedStateRegistration;
use pulsar_settings::project::ProjectSettingsRegistration;
use pulsar_world_registry::systems::COMPONENTS;
use pulsar_world_registry::{Presentation, System};

/// Agents walk: after scripts of the last frame sent them, before characters
/// and physics take their step.
const AGENTS: System = System::new("pulsar.npcs.agents", |ctx| {
    agent::drive(ctx.world, ctx.delta_seconds)
})
.after(&[COMPONENTS])
.before(&["pulsar.character.move", "pulsar.physics.step"]);

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // ── Component classes ───────────────────────────────────────────────────

    p.components()
        .class::<NavmeshComponent>(ClassSpec::default())
        .class::<NavAreaComponent>(ClassSpec::default())
        .class::<NavLinkComponent>(ClassSpec::default())
        .class::<NavAgentComponent>(ClassSpec {
            systems: &[AGENTS],
            one_server: true,
            ..ClassSpec::default()
        })
        .class::<NpcGroupComponent>(ClassSpec {
            one_server: true,
            ..ClassSpec::default()
        })
        .class::<PatrolRouteComponent>(ClassSpec::default())
        .class::<SpawnerComponent>(ClassSpec {
            one_server: true,
            ..ClassSpec::default()
        })
        .class::<ActivitySpotComponent>(ClassSpec::default())
        .class::<ScheduleComponent>(ClassSpec::default())
        .class::<DayClockComponent>(ClassSpec::default())
        .class::<SpotSearchComponent>(ClassSpec::default())
        .class::<SquadComponent>(ClassSpec::default())
        .class::<SensesComponent>(ClassSpec::default())
        .class::<AttitudesComponent>(ClassSpec::default())
        .class::<NoticeableComponent>(ClassSpec::default())
        .class::<AiControllerComponent>(ClassSpec {
            requires: &[
                agent::NAV_AGENT_CLASS_NAME,
                senses::SENSES_CLASS_NAME,
                senses::NOTICEABLE_CLASS_NAME,
            ],
            presentation: Presentation::Facade,
            one_server: true,
            ..ClassSpec::default()
        });

    // ── Settings ────────────────────────────────────────────────────────────

    // How long NPCs may take of a frame, in the open project.
    p.add(ProjectSettingsRegistration {
        origin: p.origin(),
        name: "npcs.settings",
        register: npcs_component::budget::register,
    });

    // ── The game's tick ─────────────────────────────────────────────────────

    // Read the level's tiles, follow its areas and links and the ground where
    // it is dug, before anything asks for a path.
    p.add(TickPhaseRegistration {
        origin: p.origin(),
        name: "npcs.navigation",
        before_systems: Some(|_delta_seconds| {
            Box::new(|world| {
                navmesh::play(world);
                ControlFlow::Break(())
            })
        }),
        after_scripts: None,
    });

    // A teleport waits until the navmesh is there too.
    p.add(AreaReadyRegistration {
        origin: p.origin(),
        name: "npcs.navmesh",
        is_ready: saved::is_ready,
    });

    // The hour's activity is in memory before NPCs decide: phases run in name
    // order.
    p.add(ScriptPhaseRegistration {
        origin: p.origin(),
        name: "npcs.activities",
        look: None,
        run: |world, _, seconds| schedule::run(world, seconds),
    });
    // The sun and whatever else follows the hour takes this clock's.
    p.add(pulsar_air::clock::ClockRegistration {
        origin: p.origin(),
        name: "npcs.day",
        hour: schedule::hour,
        set_hour: schedule::set_level_hour,
    });
    p.add(SharedStateRegistration {
        origin: p.origin(),
        name: "npcs.day",
        class: Some(schedule::DAY_CLOCK_CLASS_NAME),
        now: schedule::now,
        hear: schedule::hear,
    });
    // NPCs decide where scripts run: a task graph starts in the frame it is
    // chosen, and a condition graph answers at once.
    p.add(ScriptPhaseRegistration {
        origin: p.origin(),
        name: "npcs.behaviors",
        look: Some(controller::look),
        run: controller::think,
    });
    // As the server does, where there is one: its clients are told of them.
    p.add(ScriptPhaseRegistration {
        origin: p.origin(),
        name: "npcs.groups",
        look: None,
        run: |world, _, _| group::gather(world),
    });
    p.add(ScriptPhaseRegistration {
        origin: p.origin(),
        // Before "npcs.behaviors", so that a template sleeps before it acts.
        name: "npcs.arrivals",
        look: None,
        run: |world, _, seconds| spawner::run(world, seconds),
    });
    p.add(AssetChangedRegistration {
        origin: p.origin(),
        name: "npcs.behavior_file",
        on_changed: controller::file_changed,
    });
    p.add(AssetChangedRegistration {
        origin: p.origin(),
        name: "npcs.types_file",
        on_changed: navigation::file_changed,
    });

    // What an NPC thinks, for the behavior editor that started this game.
    p.add(GameQuestionRegistration {
        origin: p.origin(),
        name: watch::QUESTION,
        answer: watch::answer,
    });
}

#[cfg(test)]
mod tests {
    /// Every registration of the plugin names this root, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        assert!(
            ours.iter()
                .any(|summary| summary.category == "component.class")
        );
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.npcs"),
                "{summary:?}"
            );
        }
    }
}
