//! Watching an NPC run the behavior, in an open level or in a game that was
//! started from here: its cards light up, its memory shows what it holds, and
//! what it decides is listed under the tree.

use std::time::Duration;

use engine_backend::services::{game_line, scene_directory};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use npcs_component::watch::{self, Act, Debugging, Question, Thoughts};
use pulsar_events::{PlaybackCommand, publish_playback_command};
use rust_i18n::t;
use ui::button::Button;
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::{ActiveTheme as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex};

use super::editor::BehaviorEditor;

/// How often the NPC is looked at.
const EVERY: Duration = Duration::from_millis(100);
/// How often the running games are asked who runs the file, to have the answer
/// when the list of them opens.
const ASK_EVERY: Duration = Duration::from_secs(1);
/// NPCs listed of each level and game.
const NPCS: usize = 200;
/// Decisions listed, the newest first.
const LISTED: usize = 100;

/// Where an NPC is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// An open level, by its id in [`scene_directory`].
    Level(u64),
    /// A game in a process of its own, by its id in [`game_line`].
    Game(u64),
}

/// An NPC, by its id: it is another entity each time the level is played.
#[derive(Clone)]
struct Who {
    place: Place,
    id: String,
    name: String,
}

/// A running game with the NPCs in it that run the file.
pub struct InGame {
    name: String,
    npcs: Vec<Who>,
}

pub struct Watching {
    who: Who,
    /// `None` while it does not run.
    thoughts: Option<Thoughts>,
    _look: Task<()>,
}

/// What the NPC `id` thinks; an error when its place cannot tell now.
async fn look(place: Place, id: String, asked: Debugging) -> Result<Option<Thoughts>, String> {
    match place {
        Place::Level(level) => {
            let mut all = scene_directory::list().into_iter();
            let level = all.find(|it| it.id == level).ok_or("the level is closed")?;
            // The game may be in the middle of a step: another time, then.
            let scene = level.scene.try_write();
            let mut scene = scene.ok_or("the level is busy")?;
            Ok(watch::debug(&mut scene.world, &id, &asked))
        }
        Place::Game(game) => ask(game, &Question::Debug { id, asked }).await,
    }
}

/// Whether play is running here and can be told to pause or go on.
fn is_paused() -> bool {
    engine_state::playback::playback().read().paused
}

/// Ask a running game.
pub(super) async fn ask<T: serde::de::DeserializeOwned>(
    game: u64,
    question: &Question,
) -> Result<T, String> {
    let question = serde_json::to_value(question).map_err(|error| error.to_string())?;
    let (tell, told) = flume::bounded(1);
    game_line::ask(game, watch::QUESTION, question, move |answer| {
        let _ = tell.send(answer);
    });
    let answer = told.recv_async().await.map_err(|error| error.to_string())?;
    serde_json::from_value(answer?).map_err(|error| error.to_string())
}

/// The running games with NPCs in them that run `file`.
async fn in_games(file: String) -> Vec<InGame> {
    let mut found = Vec::new();
    for game in game_line::games() {
        let question = Question::WhoRuns {
            file: file.clone(),
            most: NPCS,
        };
        let npcs = ask::<Vec<(String, String)>>(game.id, &question).await;
        let npcs = npcs.unwrap_or_default().into_iter().map(|(id, name)| Who {
            place: Place::Game(game.id),
            id,
            name,
        });
        found.push(InGame {
            name: game.name,
            npcs: npcs.collect(),
        });
    }
    found.retain(|game| !game.npcs.is_empty());
    found
}

impl Place {
    fn is_there(self) -> bool {
        match self {
            Self::Level(id) => scene_directory::list().iter().any(|it| it.id == id),
            Self::Game(id) => game_line::games().iter().any(|it| it.id == id),
        }
    }
}

impl BehaviorEditor {
    /// Whether it watches the NPC `id`, of an open level or of the game `game`.
    pub(super) fn is_watching(&self, id: &str, game: Option<u64>) -> bool {
        self.watching.as_ref().is_some_and(|watching| {
            watching.who.id == id
                && match watching.who.place {
                    Place::Level(_) => game.is_none(),
                    Place::Game(of) => game == Some(of),
                }
        })
    }

    /// Keep [`Self::in_games`] up to date while the editor is open.
    pub(super) fn follow_games(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |editor, cx| {
            while let Ok(own) = editor.read_with(cx, |editor, _| editor.own()) {
                let found = in_games(own).await;
                if editor.update(cx, |it, _| it.in_games = found).is_err() {
                    return;
                }
                cx.background_executor().timer(ASK_EVERY).await;
            }
        })
    }

    /// The NPCs of the open levels that run this file.
    fn in_levels(&self) -> Vec<Who> {
        let own = self.own();
        let mut all = Vec::new();
        for listed in scene_directory::list() {
            let Some(scene) = listed.scene.try_read() else {
                continue;
            };
            let npcs = watch::who_runs(&scene.world, &own, NPCS).into_iter();
            all.extend(npcs.map(|npc| Who {
                place: Place::Level(listed.id),
                id: npc.id,
                name: npc.name,
            }));
        }
        all
    }

    /// Watch the first NPC there is that runs it.
    pub fn watch_first(&mut self, cx: &mut Context<Self>) {
        let mut in_games = self.in_games.iter().flat_map(|game| &game.npcs);
        let first = self.in_levels().into_iter().next();
        if let Some(who) = first.or_else(|| in_games.next().cloned()) {
            self.watch(who, cx);
        }
    }

    fn watch(&mut self, who: Who, cx: &mut Context<Self>) {
        self.stop_watching(cx);
        let (place, id) = (who.place, who.id.clone());
        let look = cx.spawn(async move |editor, cx| {
            loop {
                let Ok(asked) = editor.read_with(cx, |editor, _| Debugging {
                    breakpoints: editor.breakpoints.iter().cloned().collect(),
                    acts: editor.acts.clone(),
                }) else {
                    return;
                };
                let sent = asked.acts.clone();
                let thoughts = look(place, id.clone(), asked).await;
                let told = editor.update(cx, |editor, cx| match thoughts {
                    Ok(thoughts) => {
                        editor.delivered(&sent);
                        editor.show(thoughts, cx)
                    }
                    Err(_) if place.is_there() => {}
                    Err(_) => editor.stop_watching(cx),
                });
                if told.is_err() {
                    return;
                }
                cx.background_executor().timer(EVERY).await;
            }
        });
        self.watching = Some(Watching {
            who,
            thoughts: None,
            _look: look,
        });
        cx.notify();
    }

    /// The watched NPC has heard `sent`: play follows.
    fn delivered(&mut self, sent: &[Act]) {
        if sent.is_empty() {
            return;
        }
        self.acts.retain(|act| !sent.contains(act));
        // Only now: the game's next frame has to find the NPC told.
        if sent.contains(&Act::Step) && is_paused() {
            publish_playback_command(PlaybackCommand::Step);
        } else if sent.contains(&Act::Continue) && is_paused() {
            publish_playback_command(PlaybackCommand::TogglePause);
        }
    }

    /// Tell the watched NPC, with the next look at it.
    pub(super) fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        // Typing in a field: the last of one value is what counts.
        if let Act::Set { value, .. } = &act {
            self.acts
                .retain(|held| !matches!(held, Act::Set { value: of, .. } if of == value));
        }
        self.acts.push(act);
        cx.notify();
    }

    pub(super) fn toggle_breakpoint(&mut self, card: &str, cx: &mut Context<Self>) {
        if !self.breakpoints.remove(card) {
            self.breakpoints.insert(card.to_owned());
        }
        self.draw(cx);
        cx.notify();
    }

    pub(super) fn held_card(&self) -> Option<String> {
        let held = self.thoughts()?.held.as_ref();
        held.map(|(id, _)| id.clone())
    }

    fn stop_watching(&mut self, cx: &mut Context<Self>) {
        if let Some(watching) = self.watching.take() {
            self.acts.clear();
            // Do not leave it held. A game that cannot be told lets it go by
            // itself a minute after the last look.
            let (place, id) = (watching.who.place, watching.who.id.clone());
            let release = Debugging {
                breakpoints: Vec::new(),
                acts: vec![Act::Continue],
            };
            cx.spawn(async move |_, _| {
                let _ = look(place, id, release).await;
            })
            .detach();
            self.draw(cx);
            cx.notify();
        }
    }

    /// Show what the watched NPC thinks now.
    fn show(&mut self, thoughts: Option<Thoughts>, cx: &mut Context<Self>) {
        let Some(watching) = &mut self.watching else {
            return;
        };
        if watching.thoughts == thoughts {
            return;
        }
        let cards = |thoughts: &Option<Thoughts>| {
            let shown = thoughts.as_ref();
            shown.map(|it| (it.cards.clone(), it.scores.clone(), it.held.clone()))
        };
        let is_held =
            |thoughts: &Option<Thoughts>| thoughts.as_ref().is_some_and(|it| it.held.is_some());
        // A breakpoint was reached: the game stops with it.
        if is_held(&thoughts) && !is_held(&watching.thoughts) && !is_paused() {
            publish_playback_command(PlaybackCommand::TogglePause);
        }
        let moved = cards(&watching.thoughts) != cards(&thoughts);
        watching.thoughts = thoughts;
        if moved {
            self.draw(cx);
        }
        cx.notify();
    }

    /// What is shown: a moment of the recording, else the watched NPC.
    fn thoughts(&self) -> Option<&Thoughts> {
        let replayed = self.tape.shown.as_ref();
        replayed.or_else(|| self.watching.as_ref()?.thoughts.as_ref())
    }

    pub(super) fn active_cards(&self) -> Vec<String> {
        self.thoughts()
            .map_or_else(Vec::new, |thoughts| thoughts.cards.clone())
    }

    pub(super) fn active_scores(&self) -> Vec<(String, String)> {
        self.thoughts()
            .map_or_else(Vec::new, |thoughts| thoughts.scores.clone())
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
        let name = self.watching.as_ref().map(|it| it.who.name.clone());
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
                let this = this.read(cx);
                let item = |menu: PopupMenu, who: &Who| {
                    let (editor, who) = (editor.clone(), who.clone());
                    menu.menu_handler(who.name.clone(), move |_, cx| {
                        let who = who.clone();
                        let _ = editor.update(cx, |editor, cx| editor.watch(who, cx));
                    })
                };
                let mut menu = menu.scrollable().max_h(px(400.0));
                if this.watching.is_some() {
                    let editor = editor.clone();
                    let stop = t!("Npcs.Behavior.WatchStop").to_string();
                    menu = menu
                        .menu_handler(stop, move |_, cx| {
                            let _ = editor.update(cx, |editor, cx| editor.stop_watching(cx));
                        })
                        .separator();
                }
                let in_levels = this.in_levels();
                if in_levels.is_empty() && this.in_games.is_empty() {
                    return menu.label(t!("Npcs.Behavior.WatchNobody").to_string());
                }
                menu = in_levels.iter().fold(menu, item);
                for game in &this.in_games {
                    let title = t!("Npcs.Behavior.WatchGame", name = game.name);
                    menu = menu.separator().label(title.to_string());
                    menu = game.npcs.iter().fold(menu, item);
                }
                menu
            })
    }

    /// What the watched NPC does and decided, for under the tree.
    pub(super) fn watched(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let shown = self.thoughts();
        let name = match (&self.watching, shown) {
            (Some(watching), _) => watching.who.name.clone(),
            (None, Some(_)) => String::new(),
            (None, None) => return None,
        };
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
        let Some(thoughts) = shown else {
            let not = t!("Npcs.Behavior.WatchNot", name = name).to_string();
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
        let held = thoughts.held.as_ref().map(|(_, name)| {
            h_flex()
                .gap_2()
                .items_center()
                .text_sm()
                .child(t!("Npcs.Behavior.Debug.Paused", card = name).to_string())
                .child(
                    Button::new("behavior-step")
                        .xsmall()
                        .outline()
                        .label(t!("Npcs.Behavior.Debug.Step").to_string())
                        .on_click(cx.listener(|editor, _, _, cx| editor.act(Act::Step, cx))),
                )
                .child(
                    Button::new("behavior-continue")
                        .xsmall()
                        .outline()
                        .label(t!("Npcs.Behavior.Debug.Continue").to_string())
                        .on_click(cx.listener(|editor, _, _, cx| editor.act(Act::Continue, cx))),
                )
        });
        let not_yet = thoughts.not_yet.join(". ");
        Some(
            list.children(held)
                .child(div().text_sm().child(thoughts.doing.clone()))
                .children(
                    thoughts
                        .plans
                        .iter()
                        .map(|plan| div().text_xs().child(plan.clone())),
                )
                .children(
                    thoughts
                        .planning
                        .iter()
                        .map(|cost| div().text_xs().text_color(muted).child(cost.clone())),
                )
                .when_some(thoughts.problem.clone(), |list, problem| {
                    list.child(div().text_xs().text_color(theme.danger).child(problem))
                })
                .when(!not_yet.is_empty(), |list| {
                    list.child(div().text_xs().text_color(muted).child(not_yet))
                })
                .children(
                    (thoughts.passed_over.iter())
                        .map(|way| div().text_xs().text_color(muted).child(way.clone())),
                )
                .children(decided)
                .children(
                    thoughts
                        .costs
                        .iter()
                        .map(|cost| div().text_xs().text_color(muted).child(cost.clone())),
                ),
        )
    }
}
