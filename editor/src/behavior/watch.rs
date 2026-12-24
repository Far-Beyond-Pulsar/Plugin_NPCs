//! Watching an NPC of an open level run the behavior: its cards light up, its
//! memory shows what it holds, and what it decides is listed under the tree.

use std::time::Duration;

use engine_backend::services::scene_directory;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_component::watch::{self, Thoughts};
use rust_i18n::t;
use ui::button::Button;
use ui::popup_menu::PopupMenuExt as _;
use ui::{ActiveTheme as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex};

use super::editor::BehaviorEditor;

/// How often the NPC is looked at.
const EVERY: Duration = Duration::from_millis(100);
/// Decisions listed, the newest first.
const LISTED: usize = 100;

/// One NPC, by its id: it is another entity each time the level is played.
pub struct Watching {
    scene: u64,
    npc: String,
    name: String,
    /// `None` while it does not run.
    thoughts: Option<Thoughts>,
    _look: Task<()>,
}

impl BehaviorEditor {
    /// The NPCs of the open levels that run this file: the scene each is in,
    /// its id and its name.
    fn who_runs_it(&self) -> Vec<(u64, String, String)> {
        let own = self.own();
        let mut all = Vec::new();
        for listed in scene_directory::list() {
            let Some(scene) = listed.scene.try_read() else {
                continue;
            };
            let npcs = watch::npcs(&scene.world).into_iter();
            let npcs = npcs.filter(|npc| npc.behavior.eq_ignore_ascii_case(&own));
            all.extend(npcs.map(|npc| (listed.id, npc.id, npc.name)));
        }
        all
    }

    /// Watch the first NPC there is that runs it.
    pub fn watch_first(&mut self, cx: &mut Context<Self>) {
        if let Some((scene, npc, name)) = self.who_runs_it().into_iter().next() {
            self.watch(scene, npc, name, cx);
        }
    }

    fn watch(&mut self, scene: u64, npc: String, name: String, cx: &mut Context<Self>) {
        self.stop_watching(cx);
        let look = cx.spawn(async move |editor, cx| {
            while editor.update(cx, |editor, cx| editor.look(cx)).is_ok() {
                cx.background_executor().timer(EVERY).await;
            }
        });
        self.watching = Some(Watching {
            scene,
            npc,
            name,
            thoughts: None,
            _look: look,
        });
        cx.notify();
    }

    fn stop_watching(&mut self, cx: &mut Context<Self>) {
        let Some(watching) = self.watching.take() else {
            return;
        };
        let mut all = scene_directory::list().into_iter();
        if let Some(listed) = all.find(|it| it.id == watching.scene) {
            let mut scene = listed.scene.write();
            if let Some(instance) = watch::find(&scene.world, &watching.npc) {
                watch::set(&mut scene.world, instance, false);
            }
        }
        self.draw(cx);
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(watching) = &mut self.watching else {
            return;
        };
        let mut all = scene_directory::list().into_iter();
        let listed = all.find(|it| it.id == watching.scene);
        let mut thoughts = None;
        if let Some(listed) = &listed {
            // The game may be in the middle of a step: another time, then.
            let Some(scene) = listed.scene.try_read() else {
                return;
            };
            let instance = watch::find(&scene.world, &watching.npc);
            thoughts = instance.and_then(|instance| watch::thoughts(&scene.world, instance));
            let untold = instance.filter(|&instance| !watch::is_on(&scene.world, instance));
            drop(scene);
            if let Some(instance) = untold
                && let Some(mut scene) = listed.scene.try_write()
            {
                watch::set(&mut scene.world, instance, true);
            }
        }
        if watching.thoughts == thoughts {
            return;
        }
        let cards = |thoughts: &Option<Thoughts>| thoughts.as_ref().map(|it| it.cards.clone());
        let moved = cards(&watching.thoughts) != cards(&thoughts);
        watching.thoughts = thoughts;
        if moved {
            self.draw(cx);
        }
        cx.notify();
    }

    fn thoughts(&self) -> Option<&Thoughts> {
        self.watching.as_ref()?.thoughts.as_ref()
    }

    pub(super) fn active_cards(&self) -> Vec<String> {
        self.thoughts()
            .map_or_else(Vec::new, |thoughts| thoughts.cards.clone())
    }

    /// What the watched NPC has in the memory value `id`.
    pub(super) fn remembered(&self, id: &str) -> Option<&str> {
        let mut memory = self.thoughts()?.memory.iter();
        memory
            .find(|(value, ..)| value == id)
            .map(|(_, _, holds)| holds.as_str())
    }

    pub(super) fn watch_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let editor = cx.entity().downgrade();
        let name = self.watching.as_ref().map(|watching| watching.name.clone());
        Button::new("behavior-watch")
            .small()
            .icon(IconName::Eye)
            .selected(name.is_some())
            .label(name.unwrap_or_else(|| t!("Npcs.Behavior.Watch").to_string()))
            .tooltip(t!("Npcs.Behavior.WatchHelp").to_string())
            .popup_menu(move |menu, _, cx| {
                let Some(this) = editor.upgrade() else {
                    return menu;
                };
                let all = this.read(cx).who_runs_it();
                let mut menu = menu.scrollable().max_h(px(400.0));
                if this.read(cx).watching.is_some() {
                    let editor = editor.clone();
                    let stop = t!("Npcs.Behavior.WatchStop").to_string();
                    menu = menu
                        .menu_handler(stop, move |_, cx| {
                            let _ = editor.update(cx, |editor, cx| editor.stop_watching(cx));
                        })
                        .separator();
                }
                if all.is_empty() {
                    return menu.label(t!("Npcs.Behavior.WatchNobody").to_string());
                }
                all.into_iter().fold(menu, |menu, (scene, npc, name)| {
                    let editor = editor.clone();
                    menu.menu_handler(name.clone(), move |_, cx| {
                        let (npc, name) = (npc.clone(), name.clone());
                        let _ = editor.update(cx, |editor, cx| editor.watch(scene, npc, name, cx));
                    })
                })
            })
    }

    /// What the watched NPC does and decided, for under the tree.
    pub(super) fn watched(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let watching = self.watching.as_ref()?;
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let list = v_flex()
            .id("behavior-watched")
            .flex_shrink_0()
            .w_full()
            .h(px(180.0))
            .p_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .overflow_y_scroll();
        let Some(thoughts) = &watching.thoughts else {
            let not = t!("Npcs.Behavior.WatchNot", name = watching.name).to_string();
            return Some(list.child(div().text_sm().text_color(muted).child(not)));
        };
        let now = thoughts.decided.last().map_or(0.0, |(at, _)| *at);
        let decided = thoughts.decided.iter().rev().take(LISTED);
        let decided = decided.map(|(at, what)| {
            let before = format!("{:.1} s", at - now);
            h_flex()
                .gap_2()
                .text_xs()
                .child(div().w(px(56.0)).text_color(muted).child(before))
                .child(div().flex_1().min_w_0().child(what.clone()))
        });
        let decided: Vec<_> = decided.collect();
        let not_yet = thoughts.not_yet.join(". ");
        Some(
            list.child(div().text_sm().child(thoughts.doing.clone()))
                .when_some(thoughts.problem.clone(), |list, problem| {
                    list.child(div().text_xs().text_color(theme.danger).child(problem))
                })
                .when(!not_yet.is_empty(), |list| {
                    list.child(div().text_xs().text_color(muted).child(not_yet))
                })
                .children(decided),
        )
    }
}
