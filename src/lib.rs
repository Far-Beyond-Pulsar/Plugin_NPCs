//! NPCs (`pulsar.npcs`): the plugin's root crate, the one place the plugin
//! registers everything it contributes.
//!
//! The plugin's other crates hold the code: `npcs_nav` (tiles, paths and the
//! `.navmesh` file, no engine crate), `npcs_behavior` (the `.behavior` file
//! and its task graphs) and `npcs_component` (the components and a level's
//! navigation). This file and the modules below are the whole list of
//! what the plugin brings:
//!
//! - [`runtime`]: what a game links. The component classes and the tick that
//!   keeps a level's navigation up to date.
//! - [`files`]: the behaviors that come with it.
//! - `watch` (with the `gpu` feature): what NPCs think, shown in a running
//!   game.
//! - `editor` (with the `editor` feature): what the editor adds. The builder
//!   that keeps navmeshes matching the level, and saving their tiles.
//!
//! Every registration names this crate as its origin (`p.origin()`), so the
//! plugin gate skips all of them while a project disables the plugin. Other
//! plugins never depend on this crate.

// The plugin's descriptor (`pulsar-plugin.toml`): linking this crate installs
// the plugin; a project enables it or not (`pulsar_plugins`).
pulsar_plugins::installed!("pulsar-plugin.toml", build);

// This root's text (`locales/`).
#[cfg(feature = "editor")]
rust_i18n::i18n!("locales", fallback = "en");

pub use npcs_component;

pub mod files;
pub mod runtime;
#[cfg(feature = "gpu")]
mod watch;

#[cfg(feature = "editor")]
pub mod editor;

/// Everything the plugin registers (runtime always, editor with the `editor`
/// feature).
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // The icon the editor shows beside this plugin (Extensions window).
    #[cfg(feature = "editor")]
    p.add(pulsar_plugins::PluginIcon {
        origin: p.origin(),
        format: pulsar_plugins::IconFormat::Png,
        bytes: include_bytes!("../icon.png"),
    });
    // The settings' text, translated where shown (`locales/`).
    #[cfg(feature = "editor")]
    pulsar_plugins::translations!(p);
    p.add(files::provider(p.origin()));
    runtime::build(p);
    #[cfg(feature = "gpu")]
    watch::build(p);
    #[cfg(feature = "editor")]
    editor::build(p);
}

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
