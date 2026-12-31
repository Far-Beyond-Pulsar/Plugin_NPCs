//! How long NPCs may take of a frame: the project's one number, and what each
//! part of them has of it.
//!
//! No part takes its time where there is nothing to do. One that has more to
//! do than fits leaves the rest for the frames after, whoever waited longest
//! first; walking cannot wait, so NPCs far from every player look where they go
//! less often and walk on meanwhile ([`crate::agent`]). There is a least that costs: ten thousand on their
//! way take a little over a millisecond on four cores, however little is given.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine_state::settings::{
    ConfigManager, FieldType, NS_PROJECT, NamespaceSchema, SchemaEntry, Validator, global_config,
};

/// The owner of the project's settings.
pub const OWNER: &str = "npcs";
/// Milliseconds of a frame that NPCs may take.
pub const FRAME_MS: &str = "frame_ms";
const DEFAULT_MS: f64 = 8.0;
const LEAST_MS: f64 = 0.5;
const MOST_MS: f64 = 16.0;

/// Metres around a streaming source within which a level's saved navmesh
/// tiles are loaded while it plays.
pub const NAVMESH_M: &str = "navmesh_range";
const DEFAULT_RANGE: f64 = 256.0;
const LEAST_RANGE: f64 = 96.0;
const MOST_RANGE: f64 = 4096.0;

static UNLIMITED: AtomicBool = AtomicBool::new(false);

/// Have every frame of this process take the time it needs, so that what NPCs
/// do is the same on a slow machine: for a test of what they do.
pub fn take_the_time_it_needs() {
    UNLIMITED.store(true, Ordering::Relaxed);
}

/// What NPCs do in a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// Going where they go, together with [`Part::Ways`], which is found
    /// meanwhile.
    Walking,
    /// Finding the ways there: half of it to begin, half to go on.
    Ways,
    Looking,
    Deciding,
    /// Changing the navmesh where the level does.
    Ground,
}

impl Part {
    /// Sixteenths of the frame's time.
    fn share(self) -> u32 {
        match self {
            Self::Walking => 8,
            Self::Ways => 4,
            Self::Ground => 2,
            Self::Looking | Self::Deciding => 3,
        }
    }

    /// How long this may take of a frame in the open project.
    pub fn time(self) -> Duration {
        if UNLIMITED.load(Ordering::Relaxed) {
            return Duration::from_secs(3600);
        }
        self.of(frame(global_config()))
    }

    fn of(self, frame: Duration) -> Duration {
        frame * self.share() / 16
    }
}

/// All that NPCs may take of a frame in the open project.
pub(crate) fn whole_frame() -> Duration {
    frame(global_config())
}

fn frame(config: &ConfigManager) -> Duration {
    let set = config.get(NS_PROJECT, OWNER, FRAME_MS).ok();
    let ms = set.and_then(|value| value.as_float().ok());
    let ms = ms.unwrap_or(DEFAULT_MS).clamp(LEAST_MS, MOST_MS);
    Duration::from_secs_f64(ms / 1000.0)
}

/// How far around a streaming source the open project has navmesh tiles, metres.
pub(crate) fn navmesh_range() -> f64 {
    let set = global_config().get(NS_PROJECT, OWNER, NAVMESH_M).ok();
    let metres = set.and_then(|value| value.as_float().ok());
    metres
        .unwrap_or(DEFAULT_RANGE)
        .clamp(LEAST_RANGE, MOST_RANGE)
}

/// Register `project.npcs` (the plugin's root submits it).
pub fn register(config: &'static ConfigManager) {
    // A host that starts a game of its own, or packs one, registers again.
    if config.owner_handle(NS_PROJECT, OWNER).is_some() {
        return;
    }
    if let Err(error) = config.register(NS_PROJECT, OWNER, schema()) {
        tracing::error!("the settings of NPCs were not registered: {error}");
    }
}

fn schema() -> NamespaceSchema {
    NamespaceSchema::new("NPCs", "What NPCs may cost, and how teams take each other")
        .setting(crate::attitudes::SETTING, crate::attitudes::schema())
        .setting(
            NAVMESH_M,
            SchemaEntry::new(
                "Metres around the viewer and every player within which a playing level has \
                 the navmesh it was saved with. Around each NPC and along its way it always \
                 has it",
                DEFAULT_RANGE,
            )
            .label("Navmesh range (m)")
            .page("Performance")
            .field_type(FieldType::Slider {
                min: LEAST_RANGE,
                max: MOST_RANGE,
                step: 32.0,
            })
            .validator(Validator::float_range(LEAST_RANGE, MOST_RANGE)),
        )
        .setting(
        FRAME_MS,
        SchemaEntry::new(
            "The most milliseconds of a frame that NPCs may take. They take less where few are \
             there. With more to do than fits, NPCs far from every player look where they go \
             less often, and who waited longest looks and decides first. A frame at 60 a second has \
             16.7 milliseconds",
            DEFAULT_MS,
        )
        .label("Time for NPCs (ms per frame)")
        .page("Performance")
        .field_type(FieldType::Slider {
            min: LEAST_MS,
            max: MOST_MS,
            step: 0.5,
        })
        .validator(Validator::float_range(LEAST_MS, MOST_MS)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_have_what_the_project_says_and_no_more() {
        let config = ConfigManager::new();
        // As before the project's settings are there.
        assert_eq!(frame(&config), Duration::from_millis(8));
        let owner = config.register(NS_PROJECT, OWNER, schema()).unwrap();
        assert_eq!(frame(&config), Duration::from_millis(8));
        owner.set(FRAME_MS, 4.0).unwrap();
        assert_eq!(frame(&config), Duration::from_millis(4));
        assert!(owner.set(FRAME_MS, 0.0).is_err());

        // The ways are found while they walk.
        let one_after_another = [Part::Walking, Part::Looking, Part::Deciding, Part::Ground];
        let all: Duration = one_after_another
            .map(|part| part.of(frame(&config)))
            .iter()
            .sum();
        assert_eq!(all, Duration::from_millis(4));
        assert!(Part::Ways.of(frame(&config)) < Part::Walking.of(frame(&config)));
    }
}
