//! NPCs (`pulsar.npcs`) in the editor: the behavior editor ([`behavior`]), and
//! in the level editor the Create menu's NPCs ([`create`]), the Navigation mode
//! ([`mode`]), its panel ([`panel`]), and what is drawn on the level for them
//! ([`overlay`]). It registers nothing itself: the plugin's root
//! crate does.

rust_i18n::i18n!("locales", fallback = "en");

pub mod behavior;
pub mod create;
pub mod mode;
pub mod overlay;
pub mod panel;

pub use mode::NavigationMode;
