//! NPCs that act together: what one of a squad knows the others do, and each
//! takes a role or a target of its own.
//!
//! A [`SquadComponent`] names the squad and the memory values its member
//! shares. A member's own value goes on the squad's board; one that has none
//! of that name takes it from there, for as long as the other has it. Roles
//! and targets are [`claims`](crate::claims).

use std::collections::{BTreeMap, BTreeSet};

use engine_class_derive::{engine_class, world_component};
use npcs_behavior::runner::Runner;
use npcs_behavior::tree::Value;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::claims::{self, What};
use crate::senses;

pub const SQUAD_CLASS_NAME: &str = "SquadComponent";

/// Makes its NPC one of a squad.
#[engine_class(category = "NPCs", clone, debug, serialize, deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct SquadComponent {
    /// Members of one name are one squad. Empty: none.
    #[property]
    pub squad: String,
    /// The memory values it shares, by name, separated by commas: what its
    /// senses fill in too.
    #[property]
    pub shares: String,
}

#[world_component]
impl SquadComponent {}

impl SquadComponent {
    /// The squad, as boards and claims have it.
    pub(crate) fn name(&self) -> String {
        self.squad.trim().to_owned()
    }

    fn is_shared(&self, name: &str) -> bool {
        let mut shared = self.shares.split(',');
        shared.any(|shared| shared.trim().eq_ignore_ascii_case(name))
    }
}

/// The squad of `npc`, if it is in one.
pub(crate) fn of(world: &World, npc: Entity) -> Option<SquadComponent> {
    let found = attachments::enabled_components_of::<SquadComponent>(world, npc);
    let (_, member) = found.into_iter().next()?;
    (!member.squad.trim().is_empty()).then(|| member.clone())
}

#[derive(Default)]
struct Squad {
    /// Moves when what is on its board changes.
    revision: u64,
    /// By value name and who put it there (its bits), with the revision then.
    values: BTreeMap<(String, u64), (Value, u64)>,
}

/// The boards of a level's squads.
#[derive(Default)]
struct Boards(BTreeMap<String, Squad>);

impl Squad {
    /// Put up what `writer` has of `name`, nothing to take it down.
    fn post(&mut self, name: &str, writer: Entity, value: Option<&Value>) {
        let key = (name.to_owned(), writer.bits());
        let changed = match value {
            Some(value) if self.values.get(&key).map(|(held, _)| held) != Some(value) => {
                self.values.insert(key, (value.clone(), self.revision + 1));
                true
            }
            Some(_) => false,
            None => self.values.remove(&key).is_some(),
        };
        self.revision += u64::from(changed);
    }

    /// The latest another has of `name`.
    fn read(&self, name: &str, but: Entity) -> Option<Value> {
        self.values
            .iter()
            .filter(|((held, writer), _)| held == name && *writer != but.bits())
            .max_by_key(|(_, (_, when))| *when)
            .map(|(_, (value, _))| value.clone())
    }
}

/// How far the board of `squad` has come.
pub(crate) fn revision(world: &World, squad: &str) -> u64 {
    let boards = world.query::<&Boards>().next();
    let squad = boards.and_then(|(_, boards)| boards.0.get(squad));
    squad.map_or(0, |squad| squad.revision)
}

fn boards(world: &mut World) -> Entity {
    let held = world.query::<&Boards>().next().map(|(home, _)| home);
    held.unwrap_or_else(|| {
        let home = world.spawn();
        world.insert(home, Boards::default());
        home
    })
}

/// Take down all `npc` put up and give up what it took in its squad: its
/// behavior ended, or it is in the squad no more.
pub(crate) fn leave(world: &mut World, npc: Entity) {
    for what in [What::Role, What::Target] {
        claims::release(world, npc, what);
    }
    if let Some((home, _)) = world.query::<&Boards>().next() {
        take_down(world, home, npc);
    }
}

fn take_down(world: &mut World, home: Entity, npc: Entity) {
    if let Some(mut boards) = world.get_mut::<Boards>(home) {
        for squad in boards.0.values_mut() {
            let before = squad.values.len();
            squad.values.retain(|&(_, writer), _| writer != npc.bits());
            squad.revision += u64::from(before != squad.values.len());
        }
    }
}

/// Take down what those put up who are gone from the level.
pub(crate) fn forget_gone(world: &mut World) {
    let Some((home, boards)) = world.query::<&Boards>().next() else {
        return;
    };
    let writers = boards.0.values().flat_map(|squad| squad.values.keys());
    let gone: BTreeSet<u64> = writers
        .map(|&(_, writer)| writer)
        .filter(|&writer| !world.is_alive(Entity::from_bits(writer)))
        .collect();
    for writer in gone {
        take_down(world, home, Entity::from_bits(writer));
    }
}

/// Whether a value says anything: a sense that finds nothing says no.
fn says(value: &Value) -> bool {
    value.is_set() && *value != Value::YesNo(false)
}

/// What a sense of `npc`, one of `member`'s squad, fills the value `name`
/// with: what it senses, `own`, or else what another of the squad does.
pub(crate) fn sensed(
    world: &mut World,
    member: &SquadComponent,
    npc: Entity,
    name: &str,
    own: Value,
) -> Value {
    if !member.is_shared(name) {
        return own;
    }
    let other = exchange(world, member, npc, name, says(&own).then_some(&own));
    if says(&own) {
        own
    } else {
        other.unwrap_or(own)
    }
}

/// Put `own` up and take down what others have.
fn exchange(
    world: &mut World,
    member: &SquadComponent,
    npc: Entity,
    name: &str,
    own: Option<&Value>,
) -> Option<Value> {
    let home = boards(world);
    let squad = member.squad.trim();
    let mut boards = world.get_mut::<Boards>(home)?;
    let board = boards.0.entry(squad.to_owned()).or_default();
    board.post(name, npc, own);
    board.read(name, npc)
}

/// Share the values the tree writes. `lent` are those it has from the squad,
/// by slot.
pub(crate) fn share(
    world: &mut World,
    member: &SquadComponent,
    npc: Entity,
    runner: &mut Runner,
    lent: &mut BTreeMap<usize, Value>,
) {
    let tree = runner.tree().clone();
    for (slot, known) in tree.memory[..tree.own].iter().enumerate() {
        if known.sense.is_some() || !member.is_shared(&known.name) {
            continue;
        }
        let now = runner.memory()[slot].clone();
        let is_own = says(&now) && now != known.default && lent.get(&slot) != Some(&now);
        let other = exchange(world, member, npc, &known.name, is_own.then_some(&now));
        if is_own {
            lent.remove(&slot);
        } else if let Some(other) = other {
            lent.insert(slot, other.clone());
            runner.set(slot, other);
        } else if lent.remove(&slot).is_some() {
            runner.set(slot, known.default.clone());
        }
    }
}

fn key(what: What, squad: &str, of: &[u8]) -> claims::Key {
    let mut hash = crate::solids::Hash::default();
    hash.write(squad.trim().as_bytes());
    hash.write(&[0]);
    hash.write(of);
    (what, hash.finish())
}

/// Take `role` in the squad, which no other member then does. `none` gives up
/// the one it has.
pub fn take_role(world: &mut World, npc: Entity, role: &str) -> Result<(), String> {
    let role = role.trim().to_lowercase();
    if role == "none" {
        claims::release(world, npc, What::Role);
        return Ok(());
    }
    let member = of(world, npc).ok_or("the NPC is in no squad")?;
    let key = key(What::Role, &member.squad, role.as_bytes());
    if claims::claim(world, npc, key, 1) {
        Ok(())
    } else {
        Err(format!("another of the squad is `{role}`"))
    }
}

/// The enemy `npc` takes as its own: one that the squad sees or saw and no
/// other member has, the nearest to it.
pub fn take_target(world: &mut World, npc: Entity) -> Result<Entity, String> {
    let member = of(world, npc).ok_or("the NPC is in no squad")?;
    let squad = member.squad.trim();
    let here = senses::place(world, npc).ok_or("the NPC is not in the level")?;
    let mates = attachments::enabled_components::<SquadComponent>(world)
        .filter(|(_, _, other)| other.squad.trim() == squad)
        .map(|(_, mate, _)| mate);
    let mut known: Vec<(f64, Entity)> = mates
        .flat_map(|mate| senses::known(world, mate).seen)
        .map(|(who, at, _)| (at.distance(here), who))
        .collect();
    known.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, who) in known {
        let key = key(What::Target, squad, &who.bits().to_le_bytes());
        if claims::claim(world, npc, key, 1) {
            return Ok(who);
        }
    }
    claims::release(world, npc, What::Target);
    Err("there is no enemy that no other member has".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_keeps_what_each_put_up_and_gives_the_latest_of_others() {
        let mut world = World::new();
        let [a, b, c] = [0; 3].map(|_| world.spawn());
        let mut squad = Squad::default();
        squad.post("enemy", a, Some(&Value::Object(1)));
        squad.post("enemy", b, Some(&Value::Object(2)));
        assert_eq!(squad.read("enemy", c), Some(Value::Object(2)));
        assert_eq!(squad.read("enemy", b), Some(Value::Object(1)));
        let before = squad.revision;
        squad.post("enemy", b, Some(&Value::Object(2)));
        assert_eq!(squad.revision, before, "nothing new");
        squad.post("enemy", b, None);
        assert_eq!(squad.read("enemy", c), Some(Value::Object(1)));
        assert_eq!(squad.read("enemy", a), None);
    }

    #[test]
    fn who_is_gone_has_nothing_on_the_board() {
        let mut world = World::new();
        let [a, b] = [0; 2].map(|_| world.spawn());
        let member = SquadComponent {
            squad: "watch".into(),
            shares: "enemy".into(),
        };
        let sensed = |world: &mut World, npc, own| sensed(world, &member, npc, "enemy", own);
        sensed(&mut world, a, Value::Object(1));
        assert_eq!(sensed(&mut world, b, Value::None), Value::Object(1));
        let before = revision(&world, "watch");
        world.despawn(a);
        forget_gone(&mut world);
        assert!(revision(&world, "watch") > before, "the others are told");
        assert_eq!(sensed(&mut world, b, Value::None), Value::None);
        let (_, boards) = world.query::<&Boards>().next().unwrap();
        assert!(boards.0["watch"].values.is_empty());
    }
}
