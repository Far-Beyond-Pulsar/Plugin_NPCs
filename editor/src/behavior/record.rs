//! Recording the NPCs that run the behavior, in open levels and running
//! games, and going through what was recorded, also after they stopped.
//!
//! The recording is this editor's ([`npcs_component::record`]): in memory, and
//! gone with the tab. A new one replaces it.

use std::collections::BTreeMap;
use std::time::Duration;

use engine_backend::services::{game_line, scene_directory};
use gpui::*;
use npcs_component::record::Recording;
use npcs_component::watch::{self, Question, Thoughts};
use rust_i18n::t;
use ui::button::Button;
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::{Disableable as _, IconName, Selectable as _, Sizable as _, h_flex};

use super::editor::BehaviorEditor;
use super::watch::{Place, ask};

/// How often the NPCs are heard from.
const EVERY: Duration = Duration::from_millis(200);
/// NPCs recorded of each level and game.
const MOST: usize = 32;
/// Moments the far arrows go over.
const LEAP: usize = 10;

#[derive(Default)]
pub(super) struct Tape {
    recording: Recording,
    /// Some while it records.
    records: Option<Task<()>>,
    /// The NPC and the moment gone to.
    at: Option<(String, usize)>,
    /// What it was like then.
    pub(super) shown: Option<Thoughts>,
}

/// An NPC in the recording: it is another one in each level and game.
fn key(place: Place, id: &str) -> String {
    match place {
        Place::Level(level) => format!("level {level}/{id}"),
        Place::Game(game) => format!("game {game}/{id}"),
    }
}

async fn hear(
    place: Place,
    file: String,
    heard: BTreeMap<String, u64>,
) -> Vec<(String, String, Thoughts)> {
    match place {
        Place::Level(level) => {
            let mut all = scene_directory::list().into_iter();
            let Some(level) = all.find(|it| it.id == level) else {
                return Vec::new();
            };
            // The game may be in the middle of a step: another time, then.
            let Some(mut scene) = level.scene.try_write() else {
                return Vec::new();
            };
            watch::recorded(&mut scene.world, &file, MOST, &heard)
        }
        Place::Game(game) => {
            let question = Question::Record {
                file,
                most: MOST,
                heard,
            };
            ask(game, &question).await.unwrap_or_default()
        }
    }
}

impl BehaviorEditor {
    /// Begin a new recording, or end the one going on.
    fn record(&mut self, cx: &mut Context<Self>) {
        if self.tape.records.take().is_some() {
            cx.notify();
            return;
        }
        self.tape = Tape::default();
        self.draw(cx);
        self.tape.records = Some(cx.spawn(async move |editor, cx| {
            loop {
                let Ok(file) = editor.read_with(cx, |editor, _| editor.own()) else {
                    return;
                };
                let levels = scene_directory::list()
                    .into_iter()
                    .map(|it| Place::Level(it.id));
                let games = game_line::games().into_iter().map(|it| Place::Game(it.id));
                let places: Vec<Place> = levels.chain(games).collect();
                for place in places {
                    let Ok(heard) = editor.read_with(cx, |editor, _| {
                        let prefix = key(place, "");
                        let heard = editor.tape.recording.heard();
                        heard
                            .filter_map(|(npc, n)| Some((npc.strip_prefix(&prefix)?.into(), n)))
                            .collect::<BTreeMap<String, u64>>()
                    }) else {
                        return;
                    };
                    let found = hear(place, file.clone(), heard).await;
                    let told = editor.update(cx, |editor, cx| {
                        for (id, name, thoughts) in found {
                            editor.tape.recording.add(&key(place, &id), &name, thoughts);
                        }
                        cx.notify();
                    });
                    if told.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(EVERY).await;
            }
        }));
        cx.notify();
    }

    /// Show `npc` as it was at its moment `n`, or the nearest there is.
    fn go_to(&mut self, npc: String, n: usize, cx: &mut Context<Self>) {
        let n = n.min(self.tape.recording.moments(&npc).saturating_sub(1));
        self.tape.shown = self.tape.recording.at(&npc, n);
        self.tape.at = Some((npc, n));
        self.draw(cx);
        cx.notify();
    }

    fn close_replay(&mut self, cx: &mut Context<Self>) {
        (self.tape.at, self.tape.shown) = (None, None);
        self.draw(cx);
        cx.notify();
    }

    pub(super) fn record_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let records = self.tape.records.is_some();
        let label = if records {
            t!("Npcs.Behavior.Record.Stop")
        } else {
            t!("Npcs.Behavior.Record.Start")
        };
        Button::new("behavior-record")
            .small()
            .icon(IconName::Circle)
            .selected(records)
            .label(label.to_string())
            .tooltip(t!("Npcs.Behavior.Record.Help").to_string())
            .on_click(cx.listener(|editor, _, _, cx| editor.record(cx)))
    }

    /// Going through the recording, for under the tree; nothing without one.
    pub(super) fn replay_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.tape.recording.is_empty() {
            return None;
        }
        let editor = cx.entity().downgrade();
        let npcs = self.tape.recording.npcs();
        let at = self.tape.at.clone();
        let label = at
            .as_ref()
            .and_then(|(npc, _)| npcs.iter().find(|(key, _)| key == npc))
            .map_or_else(
                || t!("Npcs.Behavior.Record.Replay").to_string(),
                |(_, name)| name.clone(),
            );
        let choose = Button::new("behavior-replay")
            .xsmall()
            .outline()
            .label(label)
            .dropdown_caret(true)
            .popup_menu(move |menu: PopupMenu, _, _| {
                npcs.iter()
                    .fold(menu.scrollable().max_h(px(400.0)), |menu, (npc, name)| {
                        let (editor, npc) = (editor.clone(), npc.clone());
                        menu.menu_handler(name.clone(), move |_, cx| {
                            let npc = npc.clone();
                            let _ =
                                editor.update(cx, |editor, cx| editor.go_to(npc, usize::MAX, cx));
                        })
                    })
            });
        let mut bar = h_flex()
            .w_full()
            .gap_1()
            .px_2()
            .items_center()
            .child(choose);
        let Some((npc, n)) = at else {
            return Some(bar);
        };
        let moments = self.tape.recording.moments(&npc);
        let arrows = [
            ("first", "⏮", n.saturating_sub(LEAP)),
            ("back", "◀", n.saturating_sub(1)),
            ("on", "▶", n + 1),
            ("last", "⏭", n + LEAP),
        ];
        for (id, sign, to) in arrows {
            let npc = npc.clone();
            bar = bar.child(
                Button::new(id)
                    .xsmall()
                    .label(sign)
                    .disabled(to.min(moments.saturating_sub(1)) == n)
                    .on_click(
                        cx.listener(move |editor, _, _, cx| editor.go_to(npc.clone(), to, cx)),
                    ),
            );
        }
        let count = format!("{} / {moments}", (n + 1).min(moments));
        Some(
            bar.child(div().text_xs().child(count)).child(
                Button::new("behavior-replay-close")
                    .xsmall()
                    .label(t!("Npcs.Behavior.Record.Close").to_string())
                    .on_click(cx.listener(|editor, _, _, cx| editor.close_replay(cx))),
            ),
        )
    }
}
