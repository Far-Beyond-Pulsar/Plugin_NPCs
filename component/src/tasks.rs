//! What a behavior's tasks do in the level.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use engine_backend::scene::game_hooks::ScriptHost;
use glam::{DMat4, DVec3};
use npcs_behavior::runner::{Begun, Given, Host, RunId, Task};
use npcs_behavior::tree::{GraphRef, Value};
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments;
use pulsar_scene_model::hierarchy_transform::{
    set_world_transform, world_matrix_of, world_transform_of,
};
use pulsar_scenedb::{Component, Entity, World};
use pulsar_world_registry::pulsar_script_vm::Value as ScriptValue;
use pulsar_world_registry::{component_id_for_class, queue_component_event};

use crate::activity;
use crate::agent::{self, Goal, NavAgentComponent, Status, Trip};
use crate::controller::{self, AiControllerComponent, BEHAVIOR_EVENT};
use crate::costs::Planning;
use crate::planets::{Ups, turn_to};
use crate::query;
use crate::route::PatrolRouteComponent;
use crate::scripts;
use crate::spots::{self, Want};
use crate::squad;

const ANIMATION: &str = "AnimationComponent";
/// Degrees off that still count as facing.
const FACING: f32 = 2.0;

/// One NPC's surroundings, for the length of a frame's decisions.
pub struct Game<'a> {
    pub world: &'a mut World,
    pub scripts: &'a mut dyn ScriptHost,
    /// The controller's component entity.
    pub instance: Entity,
    pub owner: Entity,
}

enum Doing {
    Move,
    Route {
        route: Entity,
        at: usize,
        back: bool,
        /// It stands at a point until then.
        until: Option<f64>,
        running: bool,
    },
    Look(Goal),
    Spot {
        spot: Entity,
        /// Seconds to stay, 0 for good.
        stay: f64,
        /// When it leaves, once it is there.
        until: Option<f64>,
        there: bool,
    },
    Montage(i64),
    /// It asked its controller to remember something, and has it next time.
    Noted,
    Graph(String),
}

/// The tasks an NPC is in the middle of.
#[derive(Default)]
pub struct Tasks {
    running: BTreeMap<u64, Doing>,
    /// Where it was when its behavior began.
    home: Option<DMat4>,
    /// What its choices of a place are made from.
    seed: u64,
    /// What its Plan cards searched and have not told yet, and how long its
    /// last search took.
    planning: Planning,
    searched_for: Duration,
}

impl Tasks {
    /// Its behavior begins here, unless one began before.
    pub fn begin(&mut self, game: &mut Game) {
        if self.home.is_some() {
            return;
        }
        self.seed = game.instance.bits();
        let controller = game.world.get::<AiControllerComponent>(game.instance);
        let before = controller.and_then(|controller| controller.began_at);
        if let Some(before) = before {
            self.home = Some(DMat4::from_cols_array(&before));
            return;
        }
        self.home = world_matrix_of(game.world, game.owner);
        let controller = game.world.get_mut::<AiControllerComponent>(game.instance);
        if let Some(mut controller) = controller {
            controller.began_at = self.home.map(|home| home.to_cols_array());
        }
    }

    pub(crate) fn take_planning(&mut self) -> Planning {
        std::mem::take(&mut self.planning)
    }

    pub fn host<'a, 'g>(&'a mut self, game: &'a mut Game<'g>) -> Playing<'a, 'g> {
        Playing { tasks: self, game }
    }

    /// Whether something of it goes on in every frame.
    pub fn is_busy(&self) -> bool {
        let mut running = self.running.values();
        running.any(|doing| {
            !matches!(
                doing,
                Doing::Move | Doing::Route { .. } | Doing::Spot { .. }
            )
        })
    }

    /// Whether something of it has to go on, or has ended. `agent` is the
    /// NPC's.
    pub fn is_due(&self, world: &World, agent: Option<Entity>, clock: f64) -> bool {
        let walks = || agent.is_some_and(|agent| agent::is_moving(world, agent));
        self.running.values().any(|doing| match doing {
            Doing::Move => !walks(),
            Doing::Route { until, .. } => until.map_or_else(|| !walks(), |end| clock >= end),
            Doing::Spot { until, there, .. } => {
                if *there {
                    until.is_some_and(|end| clock >= end)
                } else {
                    !walks()
                }
            }
            Doing::Look(_) | Doing::Montage(_) | Doing::Noted | Doing::Graph(_) => true,
        })
    }

    /// Go on with what goes on, and say what ended. `clock` is the time, and
    /// `seconds` have passed since it was last asked.
    pub fn ended(
        &mut self,
        game: &mut Game,
        clock: f64,
        seconds: f64,
        mut say: impl FnMut(RunId, bool),
    ) {
        let home = self.home;
        self.running.retain(
            |&run, doing| match go_on(doing, game, home, clock, seconds) {
                Some(ok) => {
                    if let Doing::Graph(id) = doing {
                        game.scripts.end(game.world, id);
                    }
                    say(RunId(run), ok);
                    false
                }
                None => true,
            },
        );
    }
}

/// How a task ended, if it did.
fn go_on(
    doing: &mut Doing,
    game: &mut Game,
    home: Option<DMat4>,
    clock: f64,
    seconds: f64,
) -> Option<bool> {
    match doing {
        Doing::Move => walked(game),
        Doing::Route {
            route,
            at,
            back,
            until,
            running,
        } => {
            if let Some(end) = *until {
                if clock < end {
                    return None;
                }
                *until = None;
            } else {
                // A point that cannot be reached is passed over.
                walked(game)?;
                let stay = route_of(game.world, *route)
                    .and_then(|(_, points)| Some(points.points.get(*at)?.wait));
                if let Some(stay) = stay.filter(|&stay| stay > 0.0) {
                    *until = Some(clock + f64::from(stay));
                    return None;
                }
            }
            let (_, points) = route_of(game.world, *route)?;
            let Some(next) = points.after(*at, back) else {
                return Some(true);
            };
            *at = next;
            walk_to_point(game, *route, home, next, *running)
                .err()
                .map(|_| false)
        }
        Doing::Spot {
            spot,
            stay,
            until,
            there,
        } => {
            if !*there {
                if !walked(game)? {
                    activity::leave(game.world, game.owner);
                    return Some(false);
                }
                *there = true;
                *until = (*stay > 0.0).then_some(clock + *stay);
                if let Some((_, forward)) = activity::place(game.world, *spot) {
                    face(game, forward);
                }
                return None;
            }
            let over = until.is_some_and(|end| clock >= end);
            if over || activity::place(game.world, *spot).is_none() {
                activity::leave(game.world, game.owner);
                return Some(over);
            }
            None
        }
        Doing::Look(at) => {
            let Some(to) = place_of(game.world, *at) else {
                return Some(false);
            };
            let Some(mut pose) = world_transform_of(game.world, game.owner) else {
                return Some(false);
            };
            let way = to - DVec3::from_array(pose.position);
            let up = Ups::of(game.world).at(DVec3::from_array(pose.position));
            if way.reject_from_normalized(up).length() < 0.01 {
                return Some(true);
            }
            let rate = own_agent(game).map_or(540.0, |(_, agent)| agent.turn_rate.max(1.0));
            let turn = turn_to(&mut pose, up, way, rate * seconds as f32);
            if turn.abs() > 0.01 {
                set_world_transform(game.world, game.owner, pose);
            }
            (turn.abs() <= FACING).then_some(true)
        }
        Doing::Montage(handle) => {
            let playing = call(
                game,
                ANIMATION,
                "anim_is_montage_playing",
                vec![Box::new(*handle)],
            );
            match playing.map(|answer| answer.and_then(|answer| answer.downcast::<bool>().ok())) {
                Ok(Some(playing)) => (!*playing).then_some(true),
                _ => Some(false),
            }
        }
        Doing::Noted => Some(true),
        Doing::Graph(id) => scripts::outcome(game.scripts, id),
    }
}

/// Turn the NPC at once to face `way`.
fn face(game: &mut Game, way: DVec3) {
    let Some(mut pose) = world_transform_of(game.world, game.owner) else {
        return;
    };
    let up = Ups::of(game.world).at(DVec3::from_array(pose.position));
    if way.reject_from_normalized(up).length() > 0.01 {
        turn_to(&mut pose, up, way, 360.0);
        set_world_transform(game.world, game.owner, pose);
    }
}

fn walked(game: &Game) -> Option<bool> {
    let (instance, _) = own_agent(game)?;
    match agent::status(game.world, instance) {
        Status::Moving => None,
        Status::Arrived => Some(true),
        Status::Failed(_) | Status::Idle => Some(false),
    }
}

/// A task that needs something the NPC or its card has not.
type Refused = String;

/// The first enabled `T` of `object`.
pub(crate) fn first_of<T: Component>(world: &World, object: Entity) -> Option<(Entity, &T)> {
    let all = attachments::instances(world, object).into_iter();
    let mut found = all.filter_map(|instance| Some((instance, world.get::<T>(instance)?)));
    found.find(|&(instance, _)| attachments::is_enabled(world, instance))
}

/// The agent `object` walks with.
pub(crate) fn agent_of(world: &World, object: Entity) -> Option<Entity> {
    first_of::<NavAgentComponent>(world, object).map(|(instance, _)| instance)
}

fn own_agent<'w>(game: &'w Game) -> Option<(Entity, &'w NavAgentComponent)> {
    first_of(game.world, game.owner)
}

fn route_of(world: &World, object: Entity) -> Option<(Entity, PatrolRouteComponent)> {
    let object = attachments::object_of(world, object);
    let found = first_of::<PatrolRouteComponent>(world, object);
    found.map(|(_, route)| (object, route.clone()))
}

fn place_of(world: &World, goal: Goal) -> Option<DVec3> {
    match goal {
        Goal::Point(point) => Some(point),
        Goal::Object(object) => {
            world_matrix_of(world, object).map(|matrix| matrix.w_axis.truncate())
        }
    }
}

fn field<'v>(given: &'v Given, id: &str) -> Option<&'v Value> {
    given
        .iter()
        .find(|(field, _)| field == id)
        .map(|(_, value)| value)
}

fn goal(given: &Given, id: &str) -> Result<Goal, Refused> {
    match field(given, id) {
        Some(Value::Object(object)) => Ok(Goal::Object(Entity::from_bits(*object))),
        Some(Value::Position(at)) => Ok(Goal::Point(DVec3::from_array(*at))),
        _ => Err("it has nowhere to go: the value is not set".into()),
    }
}

fn set_out(game: &mut Game, to: Goal, given: &Given) -> Result<(), Refused> {
    let (instance, _) = own_agent(game).ok_or("the NPC has no Nav Agent to walk with")?;
    let stop_within = field(given, "within")
        .and_then(Value::number)
        .map(|within| within as f32);
    agent::stop(game.world, instance);
    agent::travel(
        game.world,
        instance,
        to,
        Trip {
            running: Some(runs(given)),
            stop_within,
        },
    )
}

/// Choose a place and walk there.
fn go_to_spot(
    game: &mut Game,
    given: &Given,
    want: Want,
    home: Option<DMat4>,
    seed: &mut u64,
) -> Result<(), Refused> {
    let (_, agent) = own_agent(game).ok_or("the NPC has no Nav Agent to walk with")?;
    let range = field(given, "range")
        .and_then(Value::number)
        .unwrap_or(10.0);
    let from_home = matches!(field(given, "around"), Some(Value::Text(around)) if around == "home");
    let around = home
        .filter(|_| from_home)
        .map(|home| home.w_axis.truncate())
        .or_else(|| place_of(game.world, Goal::Object(game.owner)))
        .ok_or("the NPC is not in the level")?;
    let spot = spots::find(
        game.world,
        game.owner,
        agent,
        around,
        range.max(1.0),
        want,
        seed,
    )?;
    set_out(game, Goal::Point(spot), given)
}

/// Whether a card says to run.
fn runs(given: &Given) -> bool {
    matches!(field(given, "speed"), Some(Value::Text(speed)) if speed == "run")
}

/// Where a route is: one of the NPC's own is where it began, as it takes the
/// object it is on along.
fn route_place(game: &Game, object: Entity, home: Option<DMat4>) -> Option<DMat4> {
    home.filter(|_| object == game.owner)
        .or_else(|| world_matrix_of(game.world, object))
}

fn walk_to_point(
    game: &mut Game,
    route: Entity,
    home: Option<DMat4>,
    at: usize,
    running: bool,
) -> Result<(), Refused> {
    let (object, points) = route_of(game.world, route).ok_or("the object has no Patrol Route")?;
    let point = points.points.get(at).ok_or("the route has no points")?;
    let matrix = route_place(game, object, home).ok_or("the route is not in the level")?;
    let to = matrix.transform_point3(DVec3::from_array(point.position.map(f64::from)));
    let (instance, _) = own_agent(game).ok_or("the NPC has no Nav Agent to walk with")?;
    agent::stop(game.world, instance);
    agent::travel(
        game.world,
        instance,
        Goal::Point(to),
        Trip {
            running: Some(running),
            stop_within: None,
        },
    )
}

/// The point of a route nearest to the NPC, where it joins it.
fn nearest(game: &Game, route: Entity, home: Option<DMat4>) -> Option<usize> {
    let (object, points) = route_of(game.world, route)?;
    let (matrix, here) = (
        route_place(game, object, home)?,
        place_of(game.world, Goal::Object(game.owner))?,
    );
    let away = |point: [f32; 3]| {
        matrix
            .transform_point3(DVec3::from_array(point.map(f64::from)))
            .distance_squared(here)
    };
    (0..points.points.len()).min_by(|&a, &b| {
        away(points.points[a].position).total_cmp(&away(points.points[b].position))
    })
}

type Answer = Option<Box<dyn std::any::Any>>;

/// Call a method of another plugin's component on the NPC, by name.
fn call(
    game: &mut Game,
    class: &str,
    method: &str,
    args: Vec<Box<dyn std::any::Any>>,
) -> Result<Answer, Refused> {
    call_on(game.world, game.owner, class, method, args)
}

/// Call `method` of the component of `class` that `owner` has.
fn call_on(
    world: &mut World,
    owner: Entity,
    class: &str,
    method: &str,
    mut args: Vec<Box<dyn std::any::Any>>,
) -> Result<Answer, Refused> {
    let instance = attachments::instances(world, owner)
        .into_iter()
        .find(|&instance| {
            attachments::meta(world, instance).is_some_and(|meta| meta.class_name == class)
        })
        .ok_or_else(|| format!("the NPC has no {class}"))?;
    let id = component_id_for_class(class).ok_or_else(|| format!("there is no {class} here"))?;
    world
        .call_component_method(instance, id, method, &mut args)
        .map_err(|error| error.to_string())
}

/// Play `montage` on the animation of `owner`.
pub(crate) fn play_montage(
    world: &mut World,
    owner: Entity,
    montage: String,
) -> Result<Answer, Refused> {
    let args: Vec<Box<dyn std::any::Any>> =
        vec![Box::new(montage), Box::new(1.0f32), Box::new(String::new())];
    call_on(world, owner, ANIMATION, "anim_play_montage", args)
}

/// The game as the tree sees it while it decides.
pub struct Playing<'a, 'g> {
    tasks: &'a mut Tasks,
    game: &'a mut Game<'g>,
}

impl Playing<'_, '_> {
    fn begin(&mut self, run: RunId, task: &Task, given: &Given) -> Result<Option<Doing>, Refused> {
        let Self { tasks, game } = self;
        let home = tasks.home;
        let kind = match task {
            Task::Graph(graph) => {
                let id = format!("npc:{}:{}", game.instance.bits(), run.0);
                let variables = scripts::variables(game.owner, given);
                game.scripts.start(
                    game.world,
                    &id,
                    &scripts::class_name(graph),
                    game.owner,
                    &variables,
                )?;
                return Ok(Some(Doing::Graph(id)));
            }
            Task::Built(kind) => *kind,
        };
        Ok(Some(match kind {
            "move_to" => {
                set_out(game, goal(given, "to")?, given)?;
                Doing::Move
            }
            "follow_route" => {
                let route = match field(given, "route") {
                    Some(Value::Object(route)) => Entity::from_bits(*route),
                    _ => game.owner,
                };
                let at = nearest(game, route, home)
                    .ok_or("the object has no Patrol Route with points")?;
                let running = runs(given);
                walk_to_point(game, route, home, at, running)?;
                Doing::Route {
                    route,
                    at,
                    back: false,
                    until: None,
                    running,
                }
            }
            "wander" | "take_cover" | "get_away" | "get_a_view" => {
                let want = match kind {
                    "wander" => Want::Any,
                    "take_cover" => Want::Hidden(goal(given, "from")?),
                    "get_away" => Want::Away(goal(given, "from")?),
                    _ => Want::View(goal(given, "of")?),
                };
                go_to_spot(game, given, want, home, &mut tasks.seed)?;
                Doing::Move
            }
            "use_spot" => {
                let kind = match field(given, "kind") {
                    Some(Value::Text(kind)) if kind != "any" => kind.clone(),
                    _ => String::new(),
                };
                let number = |id, or| field(given, id).and_then(Value::number).unwrap_or(or);
                let spot = activity::take(game.world, game.owner, &kind, number("range", 20.0))?;
                let walk = activity::place(game.world, spot)
                    .ok_or_else(|| Refused::from("the spot is gone"))
                    .and_then(|(at, _)| set_out(game, Goal::Point(at), given));
                if let Err(why) = walk {
                    activity::leave(game.world, game.owner);
                    return Err(why);
                }
                Doing::Spot {
                    spot,
                    stay: number("stay", 10.0),
                    until: None,
                    there: false,
                }
            }
            "take_role" => {
                let Some(Value::Text(role)) = field(given, "role") else {
                    return Err("it names no role".into());
                };
                squad::take_role(game.world, game.owner, role)?;
                return Ok(None);
            }
            "take_target" => {
                let Some(Value::Text(into)) = field(given, "into") else {
                    return Err("it names no memory value".into());
                };
                let target = squad::take_target(game.world, game.owner)?;
                let value = Value::Object(target.bits());
                controller::remember(game.world, game.instance, into.clone(), value)?;
                Doing::Noted
            }
            "find_spot" => {
                let from = match field(given, "search") {
                    Some(Value::Object(object)) => {
                        attachments::object_of(game.world, Entity::from_bits(*object))
                    }
                    _ => game.owner,
                };
                let search = query::of(game.world, from).ok_or("there is no Spot Search")?;
                let target = match field(given, "of") {
                    Some(Value::Object(_) | Value::Position(_)) => Some(goal(given, "of")?),
                    _ => None,
                };
                let (_, agent) = own_agent(game).ok_or("the NPC has no Nav Agent to walk with")?;
                let spot = query::best(game.world, game.owner, agent, &search, target)?;
                set_out(game, Goal::Point(spot), given)?;
                Doing::Move
            }
            "look_at" => Doing::Look(goal(given, "at")?),
            "play_montage" => {
                let Some(Value::Text(montage)) = field(given, "montage") else {
                    return Err("it has no montage".into());
                };
                let handle = play_montage(game.world, game.owner, montage.clone())?;
                Doing::Montage(
                    handle
                        .and_then(|handle| handle.downcast::<i64>().ok())
                        .map_or(-1, |handle| *handle),
                )
            }
            "send_event" => {
                let name = match field(given, "name") {
                    Some(Value::Text(name)) => name.clone(),
                    _ => String::new(),
                };
                queue_component_event(
                    game.world,
                    game.instance,
                    BEHAVIOR_EVENT,
                    vec![DynValue::Str(name)],
                );
                return Ok(None);
            }
            other => return Err(format!("nothing here knows how to `{other}`")),
        }))
    }
}

impl Host for Playing<'_, '_> {
    fn start(&mut self, run: RunId, task: Task<'_>, given: &Given) -> Begun {
        match self.begin(run, &task, given) {
            Ok(None) => Begun::Done(true),
            Ok(Some(doing)) => {
                self.tasks.running.insert(run.0, doing);
                Begun::Running
            }
            Err(why) => {
                tracing::debug!("an NPC's {task:?} failed: {why}");
                Begun::Done(false)
            }
        }
    }

    fn stop(&mut self, run: RunId) {
        let game = &mut *self.game;
        match self.tasks.running.remove(&run.0) {
            Some(Doing::Move | Doing::Route { .. }) => {
                if let Some((instance, _)) = own_agent(game) {
                    agent::stop(game.world, instance);
                }
            }
            Some(Doing::Montage(handle)) => {
                let _ = call(
                    game,
                    ANIMATION,
                    "anim_stop_montage",
                    vec![Box::new(handle), Box::new(-1.0f32)],
                );
            }
            Some(Doing::Graph(id)) => scripts::stop(game.scripts, game.world, &id),
            Some(Doing::Spot { .. }) => {
                if let Some((instance, _)) = own_agent(game) {
                    agent::stop(game.world, instance);
                }
                activity::leave(game.world, game.owner);
            }
            Some(Doing::Look(_) | Doing::Noted) | None => {}
        }
    }

    fn distance(&self, to: &Value) -> Option<f64> {
        let to = match to {
            Value::Object(object) => Goal::Object(Entity::from_bits(*object)),
            Value::Position(at) => Goal::Point(DVec3::from_array(*at)),
            _ => return None,
        };
        let from = place_of(self.game.world, Goal::Object(self.game.owner))?;
        Some(place_of(self.game.world, to)?.distance(from))
    }

    fn search(&mut self, search: &mut dyn FnMut()) {
        profiling::profile_scope!("NPCs::Planning");
        let began = Instant::now();
        search();
        self.tasks.searched_for = began.elapsed();
    }

    fn planned(&mut self, states: usize) {
        let planning = &mut self.tasks.planning;
        planning.searches += 1;
        planning.states += states;
        planning.time += self.tasks.searched_for;
    }

    fn replanned(&mut self) {
        self.tasks.planning.replans += 1;
    }

    fn ask(&mut self, graph: &GraphRef, given: &Given) -> bool {
        let game = &mut *self.game;
        let variables: Vec<(String, ScriptValue)> = scripts::variables(game.owner, given);
        scripts::ask(game.scripts, game.world, game.owner, graph, &variables)
    }
}
