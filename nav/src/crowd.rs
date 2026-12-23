//! Everyone there is to keep clear of, by where they are, and how each of
//! them walks among the others: by the formula of [`crate::avoid`], and by a
//! small network of [`crate::steer`] where it is crowded.

use glam::DVec2;

use crate::avoid::{Mover, patient};
use crate::squares::Squares;
use crate::steer::{self, Around, WIDE};

/// A square of the grid, metres.
const SIDE: u32 = 2;
/// How far others are looked for: at least, however slow one is, and at most.
const LEAST: f64 = 4.0;
const FURTHEST: f64 = 16.0;
/// How many of those near one count: the nearest.
pub const MOST: usize = 8;
/// Whoever has this many others this close, metres between their edges, or
/// has been slow for so many seconds is in a crowd.
const CLOSE: f64 = 1.3;
const COMPANY: usize = 3;
const SLOW: f64 = 0.5;
/// How fast someone in a crowd changes speed, m/s².
const HASTE: f64 = 8.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct One {
    pub mover: Mover,
    /// Where its feet are, and how tall it is: who walks a floor above is not
    /// in the way.
    pub floor: f64,
    pub height: f64,
}

/// Those nearest someone, nearest first.
#[derive(Clone, Copy, Debug)]
pub struct Near {
    who: [u32; MOST],
    /// Between the middles, squared.
    away: [f64; MOST],
    count: usize,
}

impl Near {
    /// Who, and how far from middle to middle.
    pub fn iter(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        let all = self.who.iter().zip(&self.away).take(self.count);
        all.map(|(&who, away)| (who as usize, away.sqrt()))
    }
}

/// Someone who asks how to go on.
#[derive(Clone, Copy, Debug)]
pub struct Ask {
    pub who: usize,
    pub near: Near,
    pub wanted: DVec2,
    /// As fast as it goes.
    pub speed: f64,
    /// See [`crate::avoid::patience`].
    pub slow: f64,
    /// Seconds it keeps to what it is told.
    pub hold: f64,
}

#[derive(Default)]
pub struct Crowd {
    all: Vec<One>,
    /// With each, where its feet are.
    squares: Squares<f64, SIDE>,
}

impl Crowd {
    pub fn new(all: Vec<One>) -> Self {
        let places: Vec<_> = (all.iter())
            .map(|one| (one.mover.position, one.floor))
            .collect();
        Self {
            squares: Squares::new(&places),
            all,
        }
    }

    pub fn all(&self) -> &[One] {
        &self.all
    }

    /// Those near number `mine` on its floor who matter at `speed`.
    pub fn near(&self, mine: usize, speed: f64) -> Near {
        let me = &self.all[mine];
        let mut near = Near {
            who: [0; MOST],
            away: [f64::MAX; MOST],
            count: 0,
        };
        let far = (me.mover.radius * 2.0 + speed * 2.4).clamp(LEAST, FURTHEST);
        self.squares.near(me.mover.position, far, |other, away| {
            if other.who as usize != mine && (other.what - me.floor).abs() < me.height {
                near.add(other.who, away);
            }
            near.away[MOST - 1]
        });
        near
    }

    /// Whether whoever asks is in a crowd, where the network steers better.
    pub fn is_tight(&self, ask: &Ask) -> bool {
        let me = &self.all[ask.who].mover;
        let mut company = 0;
        for (who, away) in ask.near.iter() {
            let other = &self.all[who].mover;
            // What does not look out is no partner for it.
            if !other.gives_way {
                return false;
            }
            company += usize::from(away - me.radius - other.radius < CLOSE);
        }
        company > 0 && (company >= COMPANY || ask.slow > SLOW)
    }

    /// The velocities for those who ask. `wall` is asked for the way from the
    /// nearest wall to someone in a crowd.
    pub fn steer(
        &self,
        asks: &[Ask],
        wall: impl Fn(&Ask) -> Option<DVec2>,
        velocities: &mut [DVec2],
    ) {
        let mut tight = [0; WIDE];
        let mut waiting = 0;
        for (index, ask) in asks.iter().enumerate() {
            if ask.wanted != DVec2::ZERO && self.is_tight(ask) {
                tight[waiting] = index;
                waiting += 1;
                if waiting == WIDE {
                    self.think(asks, &tight, &wall, velocities);
                    waiting = 0;
                }
            } else {
                velocities[index] = self.reckon(ask);
            }
        }
        if waiting > 0 {
            self.think(asks, &tight[..waiting], &wall, velocities);
        }
    }

    /// By the formula.
    fn reckon(&self, ask: &Ask) -> DVec2 {
        let me = &self.all[ask.who].mover;
        let others = ask.near.iter().map(|(who, _)| self.all[who].mover);
        patient(me, ask.wanted, ask.speed, ask.slow, others, ask.hold)
    }

    /// By the network, up to [`WIDE`] at once.
    fn think(
        &self,
        asks: &[Ask],
        who: &[usize],
        wall: &impl Fn(&Ask) -> Option<DVec2>,
        velocities: &mut [DVec2],
    ) {
        let mut around = [Around::default(); WIDE];
        for (around, &index) in around.iter_mut().zip(who) {
            let ask = &asks[index];
            let me = &self.all[ask.who].mover;
            *around = Around::new(me, ask.wanted, wall(ask));
            for (who, _) in ask.near.iter() {
                around.add(me, &self.all[who].mover);
            }
        }
        for (velocity, &index) in steer::steer(&around).into_iter().zip(who) {
            let ask = &asks[index];
            let me = &self.all[ask.who].mover;
            let change = (velocity - me.velocity).clamp_length_max(HASTE * ask.hold);
            // Those who touch are pushed apart.
            let mut push = DVec2::ZERO;
            for (who, away) in ask.near.iter() {
                let other = &self.all[who].mover;
                let over = me.radius + other.radius - away;
                if over > 0.0 {
                    push += (me.position - other.position) / away.max(1e-3) * over;
                }
            }
            velocities[index] = me.velocity + change + push * (0.4 / ask.hold).min(8.0);
        }
    }
}

impl Near {
    fn add(&mut self, who: u32, away: f64) {
        let mut at = self.count.min(MOST - 1);
        self.count = (self.count + 1).min(MOST);
        while at > 0 && self.away[at - 1] > away {
            (self.away[at], self.who[at]) = (self.away[at - 1], self.who[at - 1]);
            at -= 1;
        }
        (self.away[at], self.who[at]) = (away, who);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From 0 to 1, the same every time.
    fn numbers() -> impl FnMut() -> f64 {
        let mut state = 3u64;
        move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005) + 1;
            (state >> 33) as f64 / f64::from(1u32 << 31)
        }
    }

    fn one(x: f64, z: f64) -> One {
        One {
            mover: Mover {
                position: DVec2::new(x, z),
                radius: 0.35,
                gives_way: true,
                ..Mover::default()
            },
            floor: 0.0,
            height: 1.8,
        }
    }

    #[test]
    fn the_nearest_are_those_of_a_look_at_everyone() {
        let mut any = numbers();
        let mut spot = || one(any() * 60.0 - 30.0, any() * 60.0 - 30.0);
        let all: Vec<One> = (0..900).map(|_| spot()).collect();
        let crowd = Crowd::new(all.clone());
        for (who, speed) in (0..all.len()).zip([0.0_f64, 1.4, 4.5].into_iter().cycle()) {
            let far = (0.7 + speed * 2.4).clamp(LEAST, FURTHEST);
            let away = |other: usize| {
                let to = all[other].mover.position - all[who].mover.position;
                to.length()
            };
            let mut slow: Vec<(usize, f64)> = (0..all.len())
                .filter(|&other| other != who && away(other) < far)
                .map(|other| (other, away(other)))
                .collect();
            slow.sort_by(|a, b| a.1.total_cmp(&b.1));
            slow.truncate(MOST);
            let fast: Vec<_> = crowd.near(who, speed).iter().collect();
            assert_eq!(fast, slow, "around {who}");
        }
    }

    #[test]
    fn who_walks_a_floor_above_is_not_near() {
        let above = One {
            floor: 3.0,
            ..one(0.5, 0.0)
        };
        let nowhere = one(f64::NAN, f64::NAN);
        let crowd = Crowd::new(vec![one(0.0, 0.0), above, nowhere, one(-1.0, 0.0)]);
        let near: Vec<_> = crowd.near(0, 1.4).iter().collect();
        assert_eq!(near, [(3, 1.0)]);
        assert_eq!(crowd.near(2, 1.4).iter().count(), 0);
    }

    #[test]
    fn only_those_who_all_give_way_are_a_crowd() {
        let mut all: Vec<One> = (0..4).map(|x| one(f64::from(x) * 0.8, 0.0)).collect();
        let is_tight = |all: &[One], slow: f64| {
            let crowd = Crowd::new(all.to_vec());
            crowd.is_tight(&Ask {
                who: 0,
                near: crowd.near(0, 1.4),
                wanted: DVec2::X,
                speed: 1.4,
                slow,
                hold: 0.05,
            })
        };
        assert!(!is_tight(&all, 0.0), "two are close, one is not");
        assert!(is_tight(&all, 1.0), "it got nowhere");
        all.push(one(0.0, 0.8));
        assert!(is_tight(&all, 0.0));
        all[1].mover.gives_way = false;
        assert!(!is_tight(&all, 1.0), "a player does not give way");
    }
}
