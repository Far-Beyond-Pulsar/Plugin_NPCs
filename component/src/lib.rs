//! NPCs (`pulsar.npcs`): what a level is made of for something that walks.
//!
//! - [`components`]: the navmesh, area and link components;
//! - [`agent`]: walking an object along the navmesh;
//! - [`controller`]: running a behavior on an NPC, with its [`tasks`], the
//!   files it is read from ([`behaviors`]) and their graphs ([`scripts`]);
//! - [`senses`]: what an NPC sees, hears and feels;
//! - [`route`]: a patrol;
//! - [`types`]: the project's bodies and kinds of ground (`.navtypes`);
//! - [`navigation`]: a level's navmeshes, found in the `World` with
//!   [`navigation::of`] and kept matching its areas and links;
//! - [`build`]: keeps the tiles matching the level's colliders while it is
//!   edited, and its ground in a game too;
//! - [`probe`]: what the Navigation mode shows and tries;
//! - [`solids`]: those colliders as triangles;
//! - [`ground`]: that ground as columns.
//!
//! This crate registers nothing: the plugin's root (`npcs_plugin`) does.

pub mod agent;
pub mod behaviors;
pub mod build;
pub mod components;
pub mod controller;
pub mod ground;
pub mod navigation;
pub mod probe;
pub mod route;
pub mod scripts;
pub mod senses;
pub mod solids;
pub mod tasks;
pub mod types;

pub use agent::NavAgentComponent;
pub use components::{NavAreaComponent, NavLinkComponent, NavmeshComponent};
pub use controller::AiControllerComponent;
pub use npcs_behavior;
pub use route::PatrolRouteComponent;
pub use senses::{NoticeableComponent, SensesComponent};
