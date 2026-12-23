//! F9 in a running game shows what the NPCs near the camera think: their way,
//! what they see and hear, and the branch of their behavior.
//!
//! In a game run from its project only: whoever plays a shipped one has not
//! asked for it.

use std::any::Any;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use engine_backend::scene::SharedScene;
use engine_backend::scene::game_hooks::GameSessionRegistration;
use engine_backend::subsystems::render::helio_renderer::{
    RenderHostPart, RenderHostPartRegistration,
};
use npcs_component::show::{self, Eye};
use pulsar_events::builtin::KeyDown;

/// The key, as the engine names keys.
const KEY: &str = "F9";
/// How far off NPCs are shown, metres, and how many at most.
const FAR: f64 = 80.0;
const MOST: usize = 40;

static SHOWN: AtomicBool = AtomicBool::new(false);
/// What hears the key, for as long as the session lasts.
static LISTENS: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.add(GameSessionRegistration {
        origin: p.origin(),
        name: "npcs.watch",
        begin: Some(|hub, _| {
            SHOWN.store(false, Ordering::Relaxed);
            let Some(key) = pulsar_events::keycodes::info_for_name(KEY) else {
                return;
            };
            if pulsar_content::current().is_some_and(|content| content.is_packaged()) {
                return;
            }
            let listens = hub.bus().subscribe(move |event: &KeyDown| {
                if event.key == key.code {
                    SHOWN.fetch_xor(true, Ordering::Relaxed);
                }
            });
            if let Ok(mut held) = LISTENS.lock() {
                *held = Some(Box::new(listens));
            }
        }),
        possess: None,
        end: Some(|_| {
            SHOWN.store(false, Ordering::Relaxed);
            if let Ok(mut held) = LISTENS.lock() {
                *held = None;
            }
        }),
    });
    p.add(RenderHostPartRegistration {
        origin: p.origin(),
        name: "npcs.watch",
        new: || Box::new(Watch::default()),
    });
}

#[derive(Default)]
struct Watch {
    /// Lines of its own are on the renderer.
    drawn: bool,
}

impl RenderHostPart for Watch {
    fn publish_frame(
        &mut self,
        scene: &SharedScene,
        renderer: &mut helio::Renderer,
        camera: Option<&helio::Camera>,
    ) {
        let shown = SHOWN.load(Ordering::Relaxed);
        if self.drawn {
            renderer.debug_clear();
        }
        self.drawn = shown;
        let Some(camera) = camera.filter(|_| shown) else {
            return;
        };
        let view = camera.rotation.inverse();
        let axis = |axis: glam::Vec3| view.transform_vector3(axis).as_dvec3();
        let eye = Eye {
            at: camera.eye,
            right: axis(glam::Vec3::X),
            up: axis(glam::Vec3::Y),
        };
        let lines = show::nearest(&scene.read().world, eye, FAR, MOST);
        renderer.debug_batch(|batch| {
            for line in &lines {
                batch.line(line.from, line.to, line.color);
            }
        });
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
