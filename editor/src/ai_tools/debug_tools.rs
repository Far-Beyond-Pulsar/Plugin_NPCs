//! Watching and debugging an NPC, for an assistant: in the level played in the
//! editor, or in a game that runs in a process of its own. It asks what the
//! behavior editor asks (`npcs_component::watch`), and pauses and steps play
//! as that does.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use engine_backend::services::game_line;
use npcs_component::watch::{self, Act, Debugging, Question, Thoughts};
use pulsar_events::{PlaybackCommand, publish_playback_command};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tool_registry::ToolContext;
use tool_registry_macros::tool;
use ui_level_editor::ai_tools::open_scene;

use super::said;
use crate::behavior::editor;

/// A look that follows what was already done.
fn look_after(look: &impl Fn(Vec<Act>) -> Result<Thoughts>, acts: Vec<Act>) -> Result<Thoughts> {
    look(acts).map_err(|why| anyhow!("{why} The acts and values were applied before this."))
}

/// NPCs listed of the level and of each game, as the behavior editor lists.
pub(super) const MOST_NPCS: usize = 200;
/// Longest a game is waited for. Its line itself gives up sooner.
const ANSWER: Duration = Duration::from_secs(15);
/// How often a held card is looked for, as the behavior editor does.
const EVERY: Duration = Duration::from_millis(100);
/// Longest `wait_seconds`.
const MOST_WAIT: i64 = 50;
/// Longest the editor is given to take a pause or a resume.
const TAKES: Duration = Duration::from_millis(500);

/// The number npc_list gave a game.
pub(super) fn game_id(game: i64) -> Result<u64> {
    u64::try_from(game).map_err(|_| anyhow!("No game {game}. Use npc_list with behavior."))
}

/// Ask the game `game`, and wait for its answer on this thread.
pub(super) fn ask<T: DeserializeOwned>(game: u64, question: &Question) -> Result<T> {
    let question = serde_json::to_value(question)?;
    let (tell, told) = mpsc::channel();
    game_line::ask(game, watch::QUESTION, question, move |answer| {
        let _ = tell.send(answer);
    });
    let answer = told
        .recv_timeout(ANSWER)
        .map_err(|_| anyhow!("The game does not answer."))?;
    Ok(serde_json::from_value(answer.map_err(|why| anyhow!(why))?)?)
}

/// The NPCs of the running games that run `file`, each with its game. Whether
/// some game may have more than were listed.
pub(super) fn add_from_games(file: &str, rows: &mut Vec<Value>, silent: &mut Vec<String>) -> bool {
    let mut capped = false;
    for game in game_line::games() {
        let question = Question::WhoRuns {
            file: file.to_owned(),
            most: MOST_NPCS,
        };
        match ask::<Vec<(String, String)>>(game.id, &question) {
            Ok(npcs) => {
                capped |= npcs.len() >= MOST_NPCS;
                rows.extend(npcs.into_iter().map(|(id, name)| {
                    json!({
                        "id": id,
                        "name": name,
                        "behavior": file,
                        "game": game.id,
                        "game_name": game.name,
                    })
                }));
            }
            Err(why) => silent.push(format!("{}: {why}", game.name)),
        }
    }
    capped
}

fn is_paused() -> bool {
    engine_state::playback::playback().read().paused
}

/// Publish `command` and give the editor a moment to have play paused or not.
fn tell_play(command: PlaybackCommand, paused: bool) {
    publish_playback_command(command);
    let until = Instant::now() + TAKES;
    while is_paused() != paused && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Hold an NPC of a played level before cards, step it, let it go on, or write
/// its memory, and answer as npc_why does. Nothing is saved and nothing can be
/// undone: breakpoints and values live in the running game. Like the behavior
/// editor, this pauses play while it finds the NPC held. A card reached after
/// the call has answered holds the NPC but does not pause play. A hold ends
/// about a minute of the NPC's time after the last look, and its time stands
/// still while play is paused. Refused, with nothing done, when nothing is
/// played, for an unknown NPC, card or value, and while the Behavior editor
/// watches this NPC.
///
/// # Arguments
/// * `id` - The NPC's object id, from npc_list.
/// * `game` - For an NPC of a game in its own process, the game's number from
///   npc_list. Play is paused and stepped for such a game only if the
///   editor's Play started it.
/// * `breakpoints` - The ids of the cards to hold it before, from
///   behavior_read. Replaces the whole set, so send it with every call that
///   should keep them; left out or empty, it has none.
/// * `act` - "continue" goes on to the next breakpoint; "step" starts the card
///   it is held before and holds before the next.
/// * `set` - Memory values to write, by id, as text: a number, yes or no, an
///   object's id, "x, y, z", or "not set" to clear.
/// * `wait_seconds` - Wait up to this long, at most 50, for it to be held.
///   With "step", if the one frame starts no card, play goes on while waiting.
#[tool(category = "level_editor", effect = "writes")]
pub fn npc_debug(
    ctx: &ToolContext,
    id: String,
    game: Option<i64>,
    breakpoints: Option<Vec<String>>,
    act: Option<String>,
    set: Option<Value>,
    wait_seconds: Option<i64>,
) -> Result<Value> {
    let game = game.map(game_id).transpose()?;
    let wait = wait_seconds.unwrap_or(0);
    if !(0..=MOST_WAIT).contains(&wait) {
        bail!("wait_seconds is 0 to {MOST_WAIT}; nothing was done");
    }
    let mut acts = Vec::new();
    if let Some(set) = set {
        let values = set
            .as_object()
            .ok_or_else(|| anyhow!("set is an object of memory ids and text; nothing was done"))?;
        for (value, text) in values {
            let text = match text {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(yes) => yes.to_string(),
                Value::Null => String::new(),
                _ => bail!("'{value}' is not given as text; nothing was done"),
            };
            acts.push(Act::Set {
                value: value.clone(),
                text,
            });
        }
    }
    let act = match act.as_deref() {
        None => None,
        Some("continue") => Some(Act::Continue),
        Some("step") => Some(Act::Step),
        Some(other) => bail!("act is \"continue\" or \"step\", not \"{other}\"; nothing was done"),
    };
    // After the values, so that it goes on with them.
    acts.extend(act.clone());

    if editor::any_open() {
        let npc = id.clone();
        let watched = ui_common::ui_call::call(Duration::from_secs(10), move |cx| {
            editor::watches(&npc, game, cx)
        })
        .map_err(|why| anyhow!(why))?;
        if watched {
            bail!(
                "The Behavior editor watches this NPC and would replace the breakpoints; \
                 nothing was done. Ask the person to stop watching it"
            );
        }
    }

    let state = match game {
        Some(_) => None,
        None => Some(open_scene(ctx)?),
    };
    let breakpoints = breakpoints.unwrap_or_default();
    let look = |acts: Vec<Act>| -> Result<Thoughts> {
        let asked = Debugging {
            breakpoints: breakpoints.clone(),
            acts,
        };
        match (game, &state) {
            (Some(game), _) => ask(
                game,
                &Question::Checked {
                    id: id.clone(),
                    asked,
                },
            ),
            (None, Some(state)) => {
                let state = state.read();
                let mut world = state.scene.world_mut();
                watch::checked_debug(&mut world, &id, &asked).map_err(|why| anyhow!(why))
            }
            (None, None) => unreachable!("a level is open when no game is named"),
        }
    };

    // Play reaches the level, and of the games with a process of their own only
    // those its Play started. For another, pausing would stop something else.
    let reaches = game.is_none_or(|game| game_line::play_games().iter().any(|it| it.id == game));

    let mut thoughts = look(acts)?;
    // Only now: the game's next frame has to find the NPC told.
    let stepped = matches!(act, Some(Act::Step)) && reaches && is_paused();
    match act {
        Some(Act::Step) if stepped => publish_playback_command(PlaybackCommand::Step),
        Some(Act::Continue) if reaches && is_paused() => {
            tell_play(PlaybackCommand::TogglePause, false)
        }
        _ => {}
    }

    // Wait for a hold, and stop play with it as the editor does.
    let until = Instant::now() + Duration::from_secs(wait.unsigned_abs());
    // The one frame of a step may not start the next card, and "continue" would
    // drop the step: play goes on, and the hold stops it again.
    let mut resume_at = (stepped && wait > 0).then(|| Instant::now() + TAKES);
    if stepped {
        std::thread::sleep(EVERY);
        thoughts = look_after(&look, Vec::new())?;
    }
    while thoughts.held.is_none() && Instant::now() < until {
        if resume_at.is_some_and(|at| Instant::now() >= at) {
            resume_at = None;
            if is_paused() {
                tell_play(PlaybackCommand::TogglePause, false);
            }
        }
        std::thread::sleep(EVERY);
        thoughts = look_after(&look, Vec::new())?;
    }
    if thoughts.held.is_some() && reaches && !is_paused() {
        tell_play(PlaybackCommand::TogglePause, true);
    }

    let paused = reaches && is_paused();
    let mut answer = said(&thoughts);
    answer["play_paused"] = json!(paused);
    if paused {
        answer["note"] = json!(
            "Play is paused, and the NPC's time stands still with it. \
             npc_debug with act \"continue\" goes on."
        );
    } else if thoughts.held.is_some() {
        answer["note"] = json!(
            "It is held, but its game goes on. The hold ends about a minute after the last look."
        );
    }
    Ok(answer)
}
