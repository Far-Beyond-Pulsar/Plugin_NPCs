//! NPCs (`pulsar.npcs`) in the editor: the behavior editor ([`behavior`]), and
//! in the level editor the Create menu's NPCs ([`create`]), the Navigation mode
//! ([`mode`]), its panel ([`panel`]), and what is drawn on the level for them
//! ([`overlay`]); and the project's bodies and kinds of ground ([`types`]). An assistant has tools for it all ([`ai_tools`]). It
//! registers nothing itself: the plugin's root
//! crate does.

rust_i18n::i18n!("locales", fallback = "en");

pub mod ai_tools;
pub mod behavior;
pub mod create;
pub mod mode;
mod npc_memory;
pub mod overlay;
pub mod panel;
pub mod types;
pub mod types_assistant;

pub use mode::NavigationMode;
