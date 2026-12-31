//! NPCs (`pulsar.npcs`): what a level is made of for something that walks,
//! flies or swims.
//!
//! - [`components`]: the navmesh, area and link components;
//! - [`activity`]: spots to use, and [`claims`] on them and others;
//! - [`adjust`]: dragging senses and routes on the level;
//! - [`agent`]: moving an object to where it is sent;
//! - [`attitudes`]: how the teams take each other;
//! - [`controller`]: running a behavior on an NPC, with its [`tasks`], the
//!   files it is read from ([`behaviors`]) and their graphs ([`scripts`]);
//! - [`group`]: many NPCs from one;
//! - [`senses`]: what an NPC sees, hears and feels;
//! - [`query`]: spot searches an author makes;
//! - [`route`]: a patrol;
//! - [`saved`]: the saved tiles of a playing level, by distance;
//! - [`schedule`]: what is done at what hour;
//! - [`spawner`]: NPCs made as the game goes;
//! - [`spots`]: good places to go;
//! - [`squad`]: NPCs that act together;
//! - [`types`]: the project's bodies and kinds of ground (`.navtypes`);
//! - [`budget`]: how long all of this may take of a frame;
//! - [`costs`]: what each behavior and NPC takes of it;
//! - [`navigation`]: a level's navmeshes, found in the `World` with
//!   [`navigation::of`] and kept matching its areas and links;
//! - [`build`]: keeps the tiles matching the level's colliders while it is
//!   edited, and its ground in a game too;
//! - [`open`]: open space for those who fly or swim;
//! - [`planets`]: those of the level, for who walks round them;
//! - [`presets`]: NPCs ready to play;
//! - [`probe`]: what the Navigation mode shows and tries;
//! - [`record`]: what NPCs decided, to go through afterwards;
//! - [`show`]: what an NPC thinks, as lines;
//! - [`solids`]: those colliders as triangles;
//! - [`ground`]: that ground as columns;
//! - [`unread`]: colliders that are no ground, for the Problems panel;
//! - [`watch`]: what one NPC thinks and why, in words.
//!
//! This crate registers nothing: the plugin's root (`npcs_plugin`) does.

pub mod activity;
pub mod adjust;
pub mod agent;
pub mod attitudes;
pub mod behaviors;
pub mod budget;
pub mod build;
pub mod claims;
pub mod components;
pub mod controller;
pub mod costs;
pub mod ground;
pub mod group;
pub mod navigation;
pub mod open;
pub mod planets;
pub mod presets;
pub mod probe;
pub mod query;
pub mod record;
pub mod route;
pub mod saved;
pub mod schedule;
pub mod scripts;
pub mod senses;
pub mod show;
pub mod solids;
pub mod spawner;
pub mod spots;
pub mod squad;
pub mod tasks;
pub mod types;
pub mod unread;
pub mod watch;
mod waters;

pub use activity::ActivitySpotComponent;
pub use agent::NavAgentComponent;
pub use attitudes::AttitudesComponent;
pub use components::{NavAreaComponent, NavLinkComponent, NavmeshComponent};
pub use controller::AiControllerComponent;
pub use group::NpcGroupComponent;
pub use npcs_behavior;
pub use query::SpotSearchComponent;
pub use route::PatrolRouteComponent;
pub use schedule::{DayClockComponent, ScheduleComponent};
pub use senses::{NoticeableComponent, SensesComponent};
pub use spawner::SpawnerComponent;
pub use squad::SquadComponent;
