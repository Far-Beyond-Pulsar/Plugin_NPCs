//! The behavior editor in a bare window, without the Pulsar editor around it.
//!
//! ```text
//! cargo run --release -p npcs-examples --bin behavior_editor_standalone [file.behavior] [task name]
//! ```
//!
//! It opens `guard.behavior` beside it when no file is given. With the name of
//! a task graph of the behavior, that graph is open. With `--watch` instead, an
//! NPC that stands nowhere runs it and is watched. A `.navtypes` file opens the
//! editor of the project's bodies and kinds of ground.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// Task graphs are the Blueprint plugin's.
use blueprint_editor_plugin as _;
use engine_backend::scene::{SceneWorldExt as _, SpawnObject, new_scene};
use engine_backend::services::scene_directory;
use gpui::*;
use npcs_editor::behavior::editor::BehaviorEditor;
use npcs_editor::types::TypesEditor;
use npcs_plugin as _;
use npcs_plugin::npcs_component::AiControllerComponent;
use pulsar_game::scripting::{ScriptDriver, new_runtime};
use pulsar_world_registry::attach_value;
use ui::{Assets, Root, Theme, ThemeMode};

/// How often the watched NPC's game goes on.
const STEP: Duration = Duration::from_millis(33);

/// A level with one NPC that runs `file`, played while `cx` lives.
fn play(file: &Path, cx: &mut App) {
    let folder = file.parent().unwrap_or(Path::new("."));
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(folder.to_string_lossy().into_owned());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let npc = world
        .spawn_object(SpawnObject::new("Guard 1").with_id("guard_1"))
        .expect("an empty level takes it");
    let name = file.file_name().unwrap_or_default();
    let controller = AiControllerComponent {
        behavior_asset: name.to_string_lossy().into_owned().into(),
        ..AiControllerComponent::default()
    };
    attach_value(world, npc, controller).expect("it can have a mind");
    let scene = Arc::new(parking_lot::RwLock::new(scene));
    let listed = scene_directory::publish(&scene, Box::new(|| "Example".into()));
    let (classes, functions) = Default::default();
    let mut driver = ScriptDriver::with_parts(new_runtime(), folder, classes, functions);
    cx.spawn(async move |cx| {
        let _listed = listed;
        loop {
            driver.run_frame(&mut scene.write().world, STEP.as_secs_f64());
            cx.background_executor().timer(STEP).await;
        }
    })
    .detach();
}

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
            let watch = task.as_deref() == Some("--watch");
            if watch {
                play(&file, cx);
            }
            cx.open_window(options, move |window, cx| {
                if file.extension().is_some_and(|ending| ending == "navtypes") {
                    let editor = cx.new(|cx| TypesEditor::open(file, cx));
                    return cx.new(|cx| Root::new(editor.into(), window, cx));
                }
                let editor = cx.new(|cx| {
                    let mut editor = BehaviorEditor::open(file, window, cx);
                    if watch {
                        editor.watch_first(cx);
                    } else if let Some(task) = &task {
                        editor.open_task_named(task, cx);
                    }
                    editor
                });
                cx.new(|cx| Root::new(editor.into(), window, cx))
            })
            .expect("the window opens");
        });
}
