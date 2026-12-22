//! NPCs (`pulsar.npcs`) in the editor: the behavior editor ([`behavior`]), and
//! in the level editor the Navigation mode ([`mode`]),
//! its panel ([`panel`]), and the navmesh and the path being tried, drawn on
//! the level ([`overlay`]). It registers nothing itself: the plugin's root
//! crate does.

rust_i18n::i18n!("locales", fallback = "en");

pub mod behavior;
pub mod mode;
pub mod overlay;
pub mod panel;

pub use mode::NavigationMode;
