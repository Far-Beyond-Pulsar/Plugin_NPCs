//! Who holds what, so that two NPCs do not take the same: an activity spot, a
//! role or a target in a squad.
//!
//! An NPC holds at most one thing of each [`What`]. Those who are gone hold
//! nothing. Claims are not saved: the cards that made them make them again.

use std::collections::BTreeMap;

use pulsar_scenedb::{Entity, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    Spot,
    Role,
    Target,
}

/// One thing that can be held: its kind, and a number that names it.
pub type Key = (What, u64);

#[derive(Default)]
pub struct Book(BTreeMap<Key, Vec<Entity>>);

impl Book {
    /// Forget those who are gone.
    fn prune(&mut self, is_there: impl Fn(Entity) -> bool) {
        self.0.retain(|_, holders| {
            holders.retain(|&holder| is_there(holder));
            !holders.is_empty()
        });
    }

    /// Whether `holder` holds `key` now, which holds `room` of them. What else
    /// of its kind it held is given up only when it gets this one.
    fn claim(&mut self, holder: Entity, key: Key, room: usize) -> bool {
        let holders = self.0.get(&key).map_or(&[][..], Vec::as_slice);
        if holders.contains(&holder) {
            return true;
        }
        if holders.len() >= room {
            return false;
        }
        self.release(holder, key.0);
        self.0.entry(key).or_default().push(holder);
        true
    }

    fn release(&mut self, holder: Entity, what: What) {
        for (_, holders) in self.0.iter_mut().filter(|((held, _), _)| *held == what) {
            holders.retain(|&other| other != holder);
        }
        self.0.retain(|_, holders| !holders.is_empty());
    }
}

fn book(world: &mut World) -> Entity {
    let held = world.query::<&Book>().next().map(|(home, _)| home);
    held.unwrap_or_else(|| {
        let home = world.spawn();
        world.insert(home, Book::default());
        home
    })
}

fn change<R: Default>(world: &mut World, change: impl FnOnce(&mut Book) -> R) -> R {
    let home = book(world);
    let gone: Vec<Entity> = world.get::<Book>(home).map_or_else(Vec::new, |book| {
        let holders = book.0.values().flatten().copied();
        holders.filter(|&holder| !world.is_alive(holder)).collect()
    });
    let Some(mut book) = world.get_mut::<Book>(home) else {
        return R::default();
    };
    book.prune(|holder| !gone.contains(&holder));
    change(&mut book)
}

/// Take `key`, which has room for `room` holders. Whether it was got.
pub fn claim(world: &mut World, holder: Entity, key: Key, room: usize) -> bool {
    change(world, |book| book.claim(holder, key, room))
}

/// Give up what `holder` holds of `what`.
pub fn release(world: &mut World, holder: Entity, what: What) {
    change(world, |book| book.release(holder, what));
}

/// Give up all of it: when its behavior ends.
pub fn release_all(world: &mut World, holder: Entity) {
    if world.query::<&Book>().next().is_none() {
        return;
    }
    change(world, |book| {
        for what in [What::Spot, What::Role, What::Target] {
            book.release(holder, what);
        }
    });
}

/// How many hold `key`, not counting `but`.
pub fn held_by_others(world: &World, key: Key, but: Entity) -> usize {
    let Some((_, book)) = world.query::<&Book>().next() else {
        return 0;
    };
    let holders = book.0.get(&key).map_or(&[][..], Vec::as_slice);
    let others = holders.iter().filter(|&&holder| holder != but);
    others.filter(|&&holder| world.is_alive(holder)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thing_holds_as_many_as_it_has_room_for() {
        let mut world = World::new();
        let [a, b, c] = [0; 3].map(|_| world.spawn());
        let bench = (What::Spot, 1);
        assert!(claim(&mut world, a, bench, 2));
        assert!(claim(&mut world, a, bench, 2), "it holds it already");
        assert!(claim(&mut world, b, bench, 2));
        assert!(!claim(&mut world, c, bench, 2));
        assert_eq!(held_by_others(&world, bench, a), 1);
        release(&mut world, a, What::Spot);
        assert!(claim(&mut world, c, bench, 2));
        world.despawn(c);
        assert_eq!(held_by_others(&world, bench, a), 1);
        assert!(claim(&mut world, a, bench, 2), "who is gone holds nothing");
    }

    #[test]
    fn one_of_each_kind_and_a_refusal_keeps_what_it_had() {
        let mut world = World::new();
        let [a, b] = [0; 2].map(|_| world.spawn());
        assert!(claim(&mut world, a, (What::Role, 1), 1));
        assert!(claim(&mut world, b, (What::Role, 2), 1));
        assert!(!claim(&mut world, a, (What::Role, 2), 1));
        assert_eq!(held_by_others(&world, (What::Role, 1), b), 1);
        assert!(claim(&mut world, a, (What::Spot, 1), 1));
        release_all(&mut world, a);
        assert_eq!(held_by_others(&world, (What::Role, 1), b), 0);
        assert_eq!(held_by_others(&world, (What::Spot, 1), b), 0);
    }
}
