//! The open behavior: its document, its history, and every edit of it.

use super::library;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use ui_common::document_io::Seen;

use gpui::*;
use graphy_gpui::canvas::{CanvasEvent, GraphCanvas, system_fonts};
use graphy_gpui::{Action, CatalogEntry};
use graphy_render::{Theme, ThemeColors, Vec2};
use npcs_behavior::cases;
use npcs_behavior::document::{Behavior, MemoryValue, Node};
use npcs_behavior::edit;
use npcs_behavior::tree::{self, Problem, Value};
use npcs_component::watch::Act;
use plugin_editor_api::{DocumentId, History, SharedHistory, UndoEntry, UndoService};
use ui::ActiveTheme as _;
use ui::dock::{Panel, PanelEvent};
use ui::workspace::Workspace;

use super::canvas::{self, BehaviorProfile, Marks};
use super::graphs::{self, GraphProblem};
use super::record::Tape;
use super::tasks::OpenTask;
use super::view::Framed;
use super::watch::{InGame, Watching};

/// One step of the history: the behavior before and after it.
#[derive(Clone)]
pub struct Step {
    label: &'static str,
    /// Edits of one thing in a row are one step: typing in a field.
    of: Option<String>,
    before: Arc<Behavior>,
    after: Arc<Behavior>,
}

impl UndoEntry for Step {
    fn label(&self) -> String {
        self.label.to_owned()
    }

    fn merge(&mut self, next: &Self) -> bool {
        let same = self.of.is_some() && self.of == next.of;
        if same {
            self.after = next.after.clone();
        }
        same
    }
}

/// What Properties shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    #[default]
    Nothing,
    Card(String),
    Memory(String),
    /// A task graph.
    Task(String),
    /// A node of the open task graph.
    Step {
        task: String,
        node: String,
    },
}

/// What *Try it* plans from: values set by hand in place of the defaults, and
/// metres to the values an action gets dearer with. Never written to the file.
#[derive(Clone, Debug, Default)]
pub struct Trial {
    pub values: BTreeMap<String, Value>,
    pub metres: BTreeMap<usize, f64>,
}

pub struct BehaviorEditor {
    pub(super) file: PathBuf,
    pub(super) behavior: Arc<Behavior>,
    /// Why the file could not be read. It is not written over.
    pub(super) broken: Option<String>,
    pub(super) problems: Vec<Problem>,
    /// What was wrong with the task graphs when it was saved.
    pub(super) graph_problems: Vec<GraphProblem>,
    pub(super) selected: Selected,
    /// How saving went, when it went wrong.
    pub(super) failed: Option<String>,
    pub(super) canvas: Entity<GraphCanvas>,
    pub(super) open: Option<OpenTask>,
    pub(super) history: SharedHistory<Step>,
    pub(super) workspace: Option<Entity<Workspace>>,
    pub(super) focus: FocusHandle,
    catalog: Arc<RwLock<Vec<CatalogEntry>>>,
    pub(super) trial: Trial,
    /// Cards the watched NPC is held before. Of this editor, not the file.
    pub(super) breakpoints: BTreeSet<String>,
    /// What the watched NPC has not been told yet.
    pub(super) acts: Vec<Act>,
    /// What was recorded, and where in it we are.
    pub(super) tape: Tape,
    /// The behavior as it would run, when nothing stops it.
    tree: Option<Arc<tree::Tree>>,
    /// Behaviors this one runs, read for the checks.
    others: HashMap<String, Option<Behavior>>,
    pub(super) framed: Framed,
    pub(super) watching: Option<Watching>,
    pub(super) in_games: Vec<InGame>,
    _follow_games: Task<()>,
    /// What the file held when it was last read or written here.
    seen: Seen,
    me: WeakEntity<Self>,
}

impl EventEmitter<PanelEvent> for BehaviorEditor {}

impl Focusable for BehaviorEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for BehaviorEditor {
    fn panel_name(&self) -> &'static str {
        "Behavior Editor"
    }

    fn panel_file_path(&self, _: &App) -> Option<PathBuf> {
        Some(self.file.clone())
    }

    fn tab_unsaved(&self, _: &App) -> bool {
        self.is_dirty()
    }

    fn can_save_tab(&self, _: &App) -> bool {
        self.broken.is_none()
    }

    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> ui::dock::SaveTab {
        ui_common::document_io::save_later(self.me.clone(), cx, |editor, cx| {
            let text = editor.behavior.save();
            let written = editor
                .seen
                .check(&editor.file, text.as_bytes())
                .and_then(|()| {
                    editor.save(cx);
                    editor.failed.clone().map_or(Ok(()), Err)
                });
            Task::ready(written)
        })
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        div().text_sm().child(self.name()).into_any_element()
    }
}

pub(super) fn graph_theme(cx: &App) -> Theme {
    let theme = cx.theme();
    let opaque = |color: Hsla| {
        let color = color.to_rgb();
        [color.r, color.g, color.b, 1.0]
    };
    Theme::from_colors(&ThemeColors {
        background: opaque(theme.background),
        canvas: opaque(theme.background),
        foreground: opaque(theme.foreground),
        muted_foreground: opaque(theme.muted_foreground),
        border: opaque(theme.border),
        accent: opaque(theme.primary),
    })
}

/// A behavior is a few kilobytes: reading it here is no wait.
pub(crate) fn load(file: &Path) -> Result<Behavior, String> {
    let text = engine_fs::virtual_fs::read_to_string(file).map_err(|error| error.to_string())?;
    Behavior::load(&text).map_err(|error| error.to_string())
}

/// The behaviors open in a tab, for what changes one from outside.
static OPEN: Mutex<Vec<(PathBuf, WeakEntity<BehaviorEditor>)>> = Mutex::new(Vec::new());

fn open_editor(file: &Path) -> Option<WeakEntity<BehaviorEditor>> {
    let mut open = OPEN.lock().unwrap_or_else(|held| held.into_inner());
    open.retain(|(_, editor)| editor.is_upgradable());
    let editor = open.iter().find(|(path, _)| path == file);
    editor.map(|(_, editor)| editor.clone())
}

pub(crate) fn is_open(file: &Path) -> bool {
    open_editor(file).is_some()
}

/// Whether `file` is open with changes that are not saved.
pub(crate) fn unsaved(file: &Path, cx: &App) -> bool {
    let editor = open_editor(file).and_then(|editor| editor.upgrade());
    editor.is_some_and(|editor| editor.read(cx).is_dirty())
}

/// Whether any behavior is open in a tab.
pub(crate) fn any_open() -> bool {
    let open = OPEN.lock().unwrap_or_else(|held| held.into_inner());
    open.iter().any(|(_, editor)| editor.is_upgradable())
}

/// Whether some open behavior editor watches the NPC `id`, of a level or of
/// the game `game`.
pub(crate) fn watches(id: &str, game: Option<u64>, cx: &App) -> bool {
    let open: Vec<_> = {
        let open = OPEN.lock().unwrap_or_else(|held| held.into_inner());
        open.iter()
            .filter_map(|(_, editor)| editor.upgrade())
            .collect()
    };
    open.iter()
        .any(|editor| editor.read(cx).is_watching(id, game))
}

/// Make the open `file` hold `behavior`, as one step, and save it.
pub(crate) fn replace(file: &Path, behavior: Behavior, cx: &mut App) -> Result<(), String> {
    let gone = || "its editor was closed; try again".to_owned();
    let editor = open_editor(file).ok_or_else(gone)?;
    let write = editor.update(cx, |editor, cx| {
        // An edit or a save of such a tab does nothing.
        if editor.broken.is_some() {
            return Err("it is open, but its tab could not read it; close the tab".to_owned());
        }
        if editor.is_dirty() {
            return Err("it is open with changes that are not saved".to_owned());
        }
        editor.edit("Replace behavior", None, cx, |held| *held = behavior);
        editor.save(cx);
        editor.failed.clone().map_or(Ok(()), Err)
    });
    write.unwrap_or_else(|_| Err(gone()))
}

impl BehaviorEditor {
    pub fn open(file: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let seen = Seen::default();
        seen.note_file(&file);
        let (behavior, broken) = match load(&file) {
            Ok(behavior) => (behavior, None),
            Err(error) => (Behavior::default(), Some(error)),
        };
        let catalog: Arc<RwLock<Vec<CatalogEntry>>> = Arc::default();
        let profile = Arc::new(BehaviorProfile {
            catalog: catalog.clone(),
        });
        let graph = canvas::show(&behavior, &Marks::default());
        let canvas = cx.new(|cx| {
            GraphCanvas::new(graph, profile, system_fonts(), graph_theme(cx), cx)
                .expect("the bundled canvas font parses")
        });
        cx.subscribe_in(&canvas, window, |this, _, event: &CanvasEvent, _, cx| {
            this.on_canvas(event, cx)
        })
        .detach();
        let mut editor = Self {
            seen,
            me: cx.weak_entity(),
            file,
            behavior: Arc::new(behavior),
            broken,
            problems: Vec::new(),
            graph_problems: Vec::new(),
            selected: Selected::Nothing,
            failed: None,
            canvas,
            open: None,
            history: Arc::new(Mutex::new(History::with_capacity(200))),
            workspace: None,
            focus: cx.focus_handle(),
            catalog,
            others: HashMap::new(),
            trial: Trial::default(),
            breakpoints: BTreeSet::new(),
            acts: Vec::new(),
            tape: Tape::default(),
            tree: None,
            framed: Framed::default(),
            watching: None,
            in_games: Vec::new(),
            _follow_games: Self::follow_games(cx),
        };
        let open = (editor.file.clone(), cx.entity().downgrade());
        OPEN.lock()
            .unwrap_or_else(|held| held.into_inner())
            .push(open);
        editor.refresh(cx);
        editor.read_library(cx);
        editor.make_workspace(window, cx);
        editor
    }

    /// Read the project's graphs off the frame, and show them when they are.
    fn read_library(&mut self, cx: &mut Context<Self>) {
        let root = engine_state::get_project_path().map(PathBuf::from);
        let Some(root) = root else { return };
        let reading = cx
            .background_executor()
            .spawn(async move { library::read(&root) });
        cx.spawn(async move |editor, cx| {
            reading.await;
            let _ = editor.update(cx, |editor, cx| {
                editor.others.clear();
                editor.refresh(cx);
            });
        })
        .detach();
    }

    pub fn set_undo_service(&mut self, service: &UndoService) {
        service.adopt(&DocumentId::for_path(&self.file), &self.history);
    }

    pub fn is_dirty(&self) -> bool {
        plugin_editor_api::undo::lock(&self.history).is_dirty()
    }

    pub(super) fn name(&self) -> String {
        self.file
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
    }

    // ── Editing ─────────────────────────────────────────────────────────

    /// Change the behavior, as one step. Changes with the same `of` in a row
    /// are one step together.
    pub fn edit(
        &mut self,
        label: &'static str,
        of: Option<String>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Behavior),
    ) {
        if self.broken.is_some() {
            return;
        }
        let before = self.behavior.clone();
        change(Arc::make_mut(&mut self.behavior));
        if before != self.behavior {
            let step = Step {
                label,
                of,
                before,
                after: self.behavior.clone(),
            };
            plugin_editor_api::undo::lock(&self.history).push(step);
        }
        self.refresh(cx);
    }

    pub fn edit_card(
        &mut self,
        label: &'static str,
        card: &str,
        field: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Node),
    ) {
        let card = card.to_owned();
        self.edit(
            label,
            Some(format!("{card}/{field}")),
            cx,
            move |behavior| {
                if let Some(node) = behavior.nodes.get_mut(&card) {
                    change(node);
                }
            },
        );
    }

    pub fn edit_memory(
        &mut self,
        label: &'static str,
        id: &str,
        field: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut MemoryValue),
    ) {
        let id = id.to_owned();
        self.edit(label, Some(format!("{id}/{field}")), cx, move |behavior| {
            if let Some(value) = behavior.memory.iter_mut().find(|value| value.id == id) {
                change(value);
            }
        });
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        let behavior = &mut self.behavior;
        plugin_editor_api::undo::lock(&self.history).undo(|step| {
            *behavior = step.before.clone();
            true
        });
        self.refresh(cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        let behavior = &mut self.behavior;
        plugin_editor_api::undo::lock(&self.history).redo(|step| {
            *behavior = step.after.clone();
            true
        });
        self.refresh(cx);
    }

    /// Show the document as it is now: check it, and arrange the tree.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.check();
        *self
            .catalog
            .write()
            .unwrap_or_else(|held| held.into_inner()) =
            canvas::catalog(&self.behavior, &library::current(), &self.own());
        self.draw(cx);
        let gone = match &self.selected {
            Selected::Nothing => false,
            Selected::Card(id) => !self.behavior.nodes.contains_key(id),
            Selected::Memory(id) => !self.behavior.memory.iter().any(|value| value.id == *id),
            Selected::Task(id) | Selected::Step { task: id, .. } => {
                self.behavior.task(id).is_none()
            }
        };
        if gone {
            self.selected = Selected::Nothing;
        }
        self.show_task(cx);
        cx.notify();
    }

    /// Put the tree on the canvas, arranged.
    pub(super) fn draw(&mut self, cx: &mut Context<Self>) {
        let bad = self
            .problems
            .iter()
            .filter_map(|problem| problem.node.clone())
            .collect();
        let mut graph = canvas::show(
            &self.behavior,
            &Marks {
                bad,
                active: self.active_cards(),
                scores: self.active_scores(),
                breaks: self.breakpoints.iter().cloned().collect(),
                held: self.held_card(),
            },
        );
        let behavior = self.behavior.clone();
        self.canvas.update(cx, |canvas, cx| {
            // Shown once for the cards' sizes, then where they belong.
            canvas.merge_graph(graph.clone(), cx);
            let size = |id: &str| {
                let rect = canvas.scene().node(id).map(|card| card.rect());
                rect.map_or((120.0, 40.0), |rect| {
                    (f64::from(rect.width()), f64::from(rect.height()))
                })
            };
            canvas::arrange(&mut graph, &behavior, &size);
            canvas.merge_graph(graph, cx);
        });
    }

    /// The file as the project names it.
    pub(super) fn own(&self) -> String {
        let root = engine_state::get_project_path().map(PathBuf::from);
        let own = root
            .as_ref()
            .and_then(|root| self.file.strip_prefix(root).ok())
            .unwrap_or(&self.file);
        own.to_string_lossy().replace('\\', "/")
    }

    fn check(&mut self) {
        let root = engine_state::get_project_path().map(PathBuf::from);
        let others = Mutex::new(std::mem::take(&mut self.others));
        let open = |file: &str| {
            let mut others = others.lock().ok()?;
            others
                .entry(file.to_owned())
                .or_insert_with(|| load(&root.as_ref()?.join(file)).ok())
                .clone()
        };
        let own = self.own();
        let (tree, problems) = tree::build(&own, &self.behavior, &open);
        self.tree = tree.map(Arc::new);
        self.problems = problems;
        // Failed tests are listed with the problems; it runs all the same.
        if let Some(tree) = &self.tree {
            let cases = self.behavior.cases.iter();
            let failed = cases.filter_map(|case| cases::failure(tree, case));
            self.problems.extend(failed.map(|message| Problem {
                node: None,
                message,
                harmless: true,
            }));
        }
        self.others = others.into_inner().unwrap_or_default();
    }

    pub(super) fn plan_tree(&self) -> Option<Arc<tree::Tree>> {
        self.tree.clone()
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.broken.is_some() {
            return;
        }
        // Another behavior may have been mended since it was last read.
        self.others.clear();
        self.check();
        self.graph_problems = graphs::check(&self.own(), &self.behavior);
        let text = self.behavior.save();
        match engine_fs::virtual_fs::write_file_atomically(&self.file, text.as_bytes()) {
            Ok(()) => {
                self.seen.note(text.as_bytes());
                plugin_editor_api::undo::lock(&self.history).mark_saved();
                self.failed = None;
                self.read_library(cx);
            }
            Err(error) => {
                tracing::error!("{} was not saved: {error}", self.file.display());
                self.failed = Some(error.to_string());
            }
        }
        cx.notify();
    }

    // ── Cards ───────────────────────────────────────────────────────────

    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        let card = if let Selected::Card(id) = &selected {
            Some(id.clone())
        } else {
            None
        };
        self.selected = selected;
        self.canvas
            .update(cx, |canvas, cx| canvas.select_nodes(card, cx));
        cx.notify();
    }

    pub fn show_card(&mut self, id: &str, cx: &mut Context<Self>) {
        self.close_task(cx);
        self.select(Selected::Card(id.to_owned()), cx);
        self.canvas
            .update(cx, |canvas, cx| canvas.center_on(id, cx));
    }

    /// Add a card under `under`, or under the selected one, or beside it if
    /// that holds no branches.
    pub fn add(
        &mut self,
        node: Node,
        under: Option<String>,
        above: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let id = edit::fresh_id("n", |id| self.behavior.nodes.contains_key(id));
        let is_free = under.as_deref() == Some(canvas::START) || self.behavior.nodes.is_empty();
        let selected = if let Selected::Card(card) = &self.selected {
            Some(card.clone())
        } else {
            None
        };
        let under = under.or(selected).or_else(|| self.behavior.root.clone());
        let place = under.and_then(|under| self.branch_of(&under));
        let heights: Vec<f64> = {
            let graph = self.canvas.read(cx).graph();
            let children = place
                .as_ref()
                .map(|(parent, _)| self.behavior.nodes[parent].children.as_slice())
                .unwrap_or_default();
            children
                .iter()
                .map(|child| graph.nodes.get(child).map_or(0.0, |node| node.position.y))
                .collect()
        };
        let new = id.clone();
        self.edit("Add node", None, cx, move |behavior| {
            behavior.nodes.insert(new.clone(), node);
            if is_free {
                behavior.root = Some(new);
            } else if let Some((parent, end)) = place {
                let at = above.map_or(end, |y| {
                    heights.iter().filter(|height| **height < y).count()
                });
                if let Some(parent) = behavior.nodes.get_mut(&parent) {
                    parent.children.insert(at.min(parent.children.len()), new);
                }
            }
        });
        self.select(Selected::Card(id), cx);
    }

    /// The card that would hold a new branch for `card`, and where.
    fn branch_of(&self, card: &str) -> Option<(String, usize)> {
        let node = self.behavior.nodes.get(card)?;
        if edit::holds_branches(node) {
            return Some((card.to_owned(), node.children.len()));
        }
        self.behavior.nodes.iter().find_map(|(id, node)| {
            let at = node.children.iter().position(|child| child == card)?;
            Some((id.clone(), at + 1))
        })
    }

    pub fn add_memory(&mut self, cx: &mut Context<Self>) {
        let id = edit::fresh_id("m", |id| {
            self.behavior.memory.iter().any(|value| value.id == id)
        });
        let name = edit::fresh_id("Value ", |name| {
            self.behavior.memory.iter().any(|value| value.name == name)
        });
        let value = MemoryValue {
            id: id.clone(),
            name,
            ..MemoryValue::default()
        };
        self.edit("Add memory value", None, cx, |behavior| {
            behavior.memory.push(value)
        });
        self.select(Selected::Memory(id), cx);
    }

    // ── The canvas ──────────────────────────────────────────────────────

    fn on_canvas(&mut self, event: &CanvasEvent, cx: &mut Context<Self>) {
        match event {
            CanvasEvent::Edited {
                label, commands, ..
            } => {
                let moved = commands.iter().filter_map(|command| match command {
                    graphy::GraphCommand::MoveNode { id, .. } => Some(id.clone()),
                    _ => None,
                });
                let moved: Vec<String> = moved.collect();
                let seen = {
                    let canvas = self.canvas.read(cx);
                    let onto = if let [card] = moved.as_slice() {
                        dropped_on(canvas, card)
                    } else {
                        None
                    };
                    canvas::read(canvas.graph(), onto)
                };
                self.edit(label, None, cx, |behavior| edit::take(behavior, seen));
            }
            CanvasEvent::SelectionChanged => {
                let nodes = &self.canvas.read(cx).controller().selection.nodes;
                let mut cards = nodes.iter().filter(|id| *id != canvas::START);
                match (cards.next(), cards.next()) {
                    (Some(card), None) => self.selected = Selected::Card(card.clone()),
                    // Selecting a memory value clears the canvas.
                    (None, _)
                        if matches!(self.selected, Selected::Memory(_) | Selected::Task(_)) => {}
                    _ => self.selected = Selected::Nothing,
                }
                cx.notify();
            }
            CanvasEvent::NodePicked {
                definition,
                graph_pos,
                source,
            } => {
                let under = source.as_ref().map(|source| source.node.clone());
                self.add(
                    canvas::picked(definition),
                    under,
                    Some(f64::from(graph_pos.y)),
                    cx,
                );
            }
            CanvasEvent::Request(Action::OpenGraph(task)) => self.open_task(&task.graph_id, cx),
            CanvasEvent::Request(Action::ConnectionRefused(why)) => {
                tracing::debug!("not connected: {why}")
            }
            CanvasEvent::Rejected(why) => tracing::warn!("a behavior edit was refused: {why}"),
            CanvasEvent::Request(_) | CanvasEvent::ViewChanged => {}
        }
    }
}

/// The card under the middle of `card`'s left edge, where it was dropped.
fn dropped_on(canvas: &GraphCanvas, card: &str) -> Option<(String, String)> {
    let rect = canvas.scene().node(card)?.rect();
    let at = Vec2::new(
        rect.min.x + rect.width().min(60.0) * 0.5,
        rect.min.y + rect.height() * 0.5,
    );
    let under = canvas.scene().nodes.iter().find(|other| {
        let rect = other.rect();
        other.id != card
            && other.id != canvas::START
            && (rect.min.x..=rect.max.x).contains(&at.x)
            && (rect.min.y..=rect.max.y).contains(&at.y)
    })?;
    Some((card.to_owned(), under.id.clone()))
}
