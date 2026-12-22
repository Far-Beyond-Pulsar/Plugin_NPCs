//! The behavior editor in a bare window, without the Pulsar editor around it.
//!
//! ```text
//! cargo run --release -p npcs-examples --bin behavior_editor_standalone [file.behavior] [task name]
//! ```
//!
//! It opens `guard.behavior` beside it when no file is given. With the name of
//! a task graph of the behavior, that graph is open.

use std::path::PathBuf;

// Task graphs are the Blueprint plugin's.
use blueprint_editor_plugin as _;
use gpui::*;
use npcs_editor::behavior::editor::BehaviorEditor;
use npcs_plugin as _;
use ui::{Assets, Root, Theme, ThemeMode};

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("guard.behavior"),
        PathBuf::from,
    );
    let task = args.next();
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            ui::init(cx);
            ui::themes::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let bounds = Bounds {
                origin: point(px(60.0), px(60.0)),
                size: size(px(1600.0), px(960.0)),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Behavior Editor".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            cx.open_window(options, move |window, cx| {
                let editor = cx.new(|cx| {
                    let mut editor = BehaviorEditor::open(file, window, cx);
                    if let Some(task) = &task {
                        editor.open_task_named(task, cx);
                    }
                    editor
                });
                cx.new(|cx| Root::new(editor.into(), window, cx))
            })
            .expect("the window opens");
        });
}
