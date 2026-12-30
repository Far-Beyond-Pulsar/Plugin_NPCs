//! Where a script has the colliders that it moves in a playing level: doors,
//! lifts, a crate that is put somewhere else.
//!
//! The navmesh leaves them out: a [`NavAreaComponent`] says there where a door
//! blocks. Open space ([`crate::open`]) has nothing of the kind, so it is told
//! of each that moved, five times a second. While one is on its way it is where
//! it will be by the next look too, so that nobody flies into the place it is
//! about to take. What is on or under an NPC is none of them: those keep clear
//! of each other as bodies.
//!
//! [`NavAreaComponent`]: crate::components::NavAreaComponent

use super::*;

/// How often it is looked at where they are.
const LOOK: Duration = Duration::from_millis(200);
/// One that moved by less than this, metres, or whose axes turned by less, is
/// where it was.
const MOVED: f64 = 0.01;
const TURNED: f64 = 1e-3;
/// One that went further than this between two looks was put there, metres.
const JUMP: f64 = 5.0;

#[derive(Default)]
pub(super) struct Moving {
    /// Of where objects are, and of what they are under.
    cursors: Option<[ChangeCursor; 2]>,
    looked: Option<Instant>,
    /// The colliders on each object and on those under it.
    under: HashMap<Entity, Vec<Entity>>,
    /// Those of NPCs.
    of_npcs: HashSet<Entity>,
    /// Those that a script moves, or has moved.
    moved: HashMap<Entity, Moved>,
}

struct Moved {
    planet: Option<Entity>,
    at: DMat4,
    /// It was elsewhere at the look before.
    is_going: bool,
    /// Where it is, and where it is about to be.
    solids: Vec<(Arc<Solid>, DVec3, DVec3)>,
}

/// What of the colliders is not as it was.
#[derive(Default)]
pub(super) struct Changed {
    /// Those that stand still: some came or went, or one began to move.
    pub still: bool,
    pub moving: bool,
}

impl Moving {
    /// Look where they are now, adding where they are not as they were.
    /// `is_read`: `known` was just read again.
    pub fn follow(
        &mut self,
        world: &World,
        planets: &Planets,
        known: &HashMap<Entity, Known>,
        is_read: bool,
        touched: &mut Vec<Touched>,
    ) -> Changed {
        let now = Instant::now();
        let is_new = self.cursors.is_none();
        let is_due = self.looked.is_none_or(|looked| now >= looked + LOOK);
        if !(is_new || is_read || is_due) {
            return Changed::default();
        }
        profiling::profile_scope!("NPCs::MovingColliders");
        let [places, parents] = self.cursors.get_or_insert_with(|| {
            [
                world.open_change_cursor_coalesced::<Transform>(),
                world.open_change_cursor::<Parent>(),
            ]
        });
        let (mut changes, mut other) = (Vec::new(), Vec::new());
        let is_lost = world.read_changes(places, &mut changes) == ChangeRead::Overflowed;
        let is_other = world.read_changes(parents, &mut other) == ChangeRead::Overflowed;
        let mut changed = Changed {
            still: is_new || is_read,
            moving: is_new,
        };
        if is_new {
            // Nobody followed them until now.
            let (low, high) = (Region::EVERYWHERE.min, Region::EVERYWHERE.max);
            let all = planets.all().iter().map(|planet| Some(planet.object));
            touched.extend(all.chain([None]).map(|planet| (planet, low, high)));
        }
        let is_all = is_new || is_read || is_lost || is_other || !other.is_empty();
        if is_all {
            self.sort(world, known);
            let of_npcs = &self.of_npcs;
            self.moved.retain(|instance, moved| {
                let stays = known.contains_key(instance) && !of_npcs.contains(instance);
                if !stays {
                    touched.extend(moved.bounds());
                    changed.moving = true;
                }
                stays
            });
        }
        let look_at: HashSet<Entity> = if is_all {
            let all = known.keys().copied();
            all.filter(|one| !self.of_npcs.contains(one)).collect()
        } else {
            // What is on a planet that moves goes along.
            let is_planet = |object| planets.all().iter().any(|planet| planet.object == object);
            let moved = changes.iter().map(|change| change.entity);
            let moved = moved.filter(|&object| !is_planet(object));
            let moved = moved.filter_map(|object| self.under.get(&object)).flatten();
            let going = self.moved.iter().filter(|(_, moved)| moved.is_going);
            let going = going.map(|(instance, _)| instance);
            moved.chain(going).copied().collect()
        };
        self.looked = Some(now);
        for instance in look_at {
            let Some(one) = known.get(&instance) else {
                continue;
            };
            let Some(placed) = solids::placed(world, one.owner) else {
                continue;
            };
            let (planet, at) = on_ground(planets, placed);
            let before = self.moved.get(&instance);
            let (was_on, was) = before.map_or((one.planet, one.at), |it| (it.planet, it.at));
            let stays = planet == was_on && is_near(was, at);
            let is_known = before.is_some() || !one.is_carried;
            if stays && is_known && !(before.is_some_and(|it| it.is_going || is_read)) {
                continue;
            }
            // How it went on since the look before, once more.
            let step = at.w_axis.truncate().distance(was.w_axis.truncate());
            let is_going = !stays && !is_new && is_known && planet == was_on && step < JUMP;
            let ahead = is_going.then(|| at * was.inverse() * at);
            let solids = [Some(at), ahead].into_iter().flatten();
            let solids = solids.filter_map(|at| one.solid_at(at));
            let moved = Moved {
                planet,
                // So that one that creeps is noticed in the end.
                at: if stays { was } else { at },
                is_going,
                solids: solids.collect(),
            };
            touched.extend(moved.bounds());
            match self.moved.insert(instance, moved) {
                Some(before) => touched.extend(before.bounds()),
                None if !one.is_carried => {
                    touched.extend(one.bounds());
                    changed.still = true;
                }
                None => {}
            }
            changed.moving = true;
        }
        changed
    }

    /// See which colliders move with which objects.
    fn sort(&mut self, world: &World, known: &HashMap<Entity, Known>) {
        let npcs = attachments::enabled_components::<NavAgentComponent>(world);
        let npcs: HashSet<Entity> = npcs.map(|(_, object, _)| object).collect();
        self.under.clear();
        self.of_npcs.clear();
        for (&instance, one) in known {
            let mut above = Vec::new();
            let mut at = Some(one.owner);
            while let Some(object) = at.filter(|_| above.len() < MAX_DEPTH) {
                above.push(object);
                at = world.get::<Parent>(object).map(|parent| parent.0);
            }
            if above.iter().any(|object| npcs.contains(object)) {
                self.of_npcs.insert(instance);
                continue;
            }
            for object in above {
                self.under.entry(object).or_default().push(instance);
            }
        }
    }

    /// Whether `instance` stands where it was read, and is no NPC's.
    pub fn is_still(&self, instance: Entity) -> bool {
        !self.moved.contains_key(&instance) && !self.of_npcs.contains(&instance)
    }

    /// Those that move or have moved, where they are.
    pub fn stands(&self) -> impl Iterator<Item = (Option<Entity>, Arc<Solid>, DVec3, DVec3)> {
        self.moved.values().flat_map(|moved| {
            let all = moved.solids.iter();
            all.map(|(solid, low, high)| (moved.planet, solid.clone(), *low, *high))
        })
    }
}

impl Moved {
    fn bounds(&self) -> impl Iterator<Item = Touched> {
        let all = self.solids.iter();
        all.map(|&(_, low, high)| (self.planet, low, high))
    }
}

impl Known {
    /// Its solid if it stood at `at`.
    fn solid_at(&self, at: DMat4) -> Option<(Arc<Solid>, DVec3, DVec3)> {
        let shown = self.shown.as_deref().map(Vec::as_slice);
        let solid = solids::solid(&self.collider, at, shown)?;
        let (low, high) = solid.bounds()?;
        Some((Arc::new(solid), low, high))
    }
}

fn is_near(a: DMat4, b: DMat4) -> bool {
    let off = |axis: usize| a.col(axis).distance(b.col(axis));
    (0..3).all(|axis| off(axis) < TURNED) && off(3) < MOVED
}
