//! Everyone there is to keep clear of, by where they are, and how each of
//! them walks among the others: by the formula of [`crate::avoid`], and by a
//! small network of [`crate::steer`] where it is crowded.

use glam::{DVec2, DVec3};

use crate::avoid::{Mover, patient};
use crate::ball::MOST as WIDEST;
use crate::body::Grid;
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

/// How far the maps of one ball are from those of the next in the squares,
/// metres.
const BESIDE: f64 = 1.0e8;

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
    /// Over the ground, as every velocity here.
    pub wanted: DVec2,
    /// As fast as it goes.
    pub speed: f64,
    /// See [`crate::avoid::patience`].
    pub slow: f64,
    /// Seconds it keeps to what it is told.
    pub hold: f64,
}

/// How someone is to go on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steered {
    pub velocity: DVec2,
    /// Apart from those it touches, metres a second, besides: whoever is
    /// pushed goes on as it did.
    pub shove: DVec2,
}

#[derive(Default)]
pub struct Crowd {
    all: Vec<One>,
    /// With each, where its feet are.
    squares: Squares<f64, SIDE>,
    around: Option<Round>,
}

/// Where someone is who walks round a ball: which of the balls, and where
/// around its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnBall {
    pub ball: u32,
    pub at: DVec3,
}

/// What a crowd needs besides when some of it walk round balls.
struct Round {
    spots: Vec<Option<Spot>>,
    /// Whoever is near a map's edge is in the squares of each map there: who
    /// it is, by its number there.
    who: Vec<u32>,
}

impl Round {
    /// `mover`, who is number `who`, as number `mine` sees it.
    fn seen(&self, mover: Mover, mine: usize, who: usize) -> Mover {
        match (&self.spots[who], &self.spots[mine]) {
            (Some(spot), Some(mine)) => spot.seen(mover, mine),
            _ => mover,
        }
    }
}

/// Someone on a ball.
#[derive(Clone, Copy)]
struct Spot {
    on: OnBall,
    /// On its map, as the squares have it.
    map: DVec2,
    velocity: DVec3,
    /// Up, and the ground's x and z.
    frame: [DVec3; 3],
}

impl Spot {
    fn new(grids: &[Grid], on: OnBall, velocity: DVec2) -> Option<Self> {
        let grid = grids.get(on.ball as usize).filter(|_| on.at.is_finite())?;
        let frame = grid.frame(on.at);
        Some(Self {
            on,
            map: Self::place(grid.to_map(on.at), on.ball),
            velocity: frame[1] * velocity.x + frame[2] * velocity.y,
            frame,
        })
    }

    /// The maps of each ball lie beside the level and those of the others.
    fn place(map: DVec3, ball: u32) -> DVec2 {
        DVec2::new(map.x, map.z + f64::from(ball + 1) * BESIDE)
    }

    fn seen(&self, mover: Mover, by: &Self) -> Mover {
        let along = |way: DVec3| DVec2::new(way.dot(by.frame[1]), way.dot(by.frame[2]));
        Mover {
            position: along(self.on.at - by.on.at),
            velocity: along(self.velocity),
            ..mover
        }
    }
}

impl Crowd {
    pub fn new(all: Vec<One>) -> Self {
        let places: Vec<_> = (all.iter())
            .map(|one| (one.mover.position, one.floor))
            .collect();
        Self {
            squares: Squares::new(&places),
            all,
            around: None,
        }
    }

    /// The same when some walk round the balls of `grids`: where `on` says so,
    /// a position is not looked at, and a velocity is along the ground there
    /// ([`Grid::frame`]).
    pub fn around(grids: &[Grid], all: Vec<One>, on: &[Option<OnBall>]) -> Self {
        let (mut places, mut who) = (Vec::with_capacity(all.len()), Vec::new());
        let spots = (0..).zip(all.iter().zip(on)).map(|(number, (one, on))| {
            let spot = on.and_then(|on| Spot::new(grids, on, one.mover.velocity));
            let mut put = |place| {
                places.push((place, one.floor));
                who.push(number);
            };
            match &spot {
                None if on.is_none() => put(one.mover.position),
                None => {}
                Some(Spot { on, .. }) => {
                    let grid = &grids[on.ball as usize];
                    let maps = grid.maps(grid.to_map(on.at), FURTHEST);
                    maps.for_each(|map| put(Spot::place(map, on.ball)));
                }
            }
            spot
        });
        let spots = spots.collect();
        Self {
            squares: Squares::new(&places),
            around: Some(Round { spots, who }),
            all,
        }
    }

    /// Number `who` as number `mine` sees it.
    #[inline]
    fn seen(&self, mine: usize, who: usize) -> Mover {
        let mover = self.all[who].mover;
        match &self.around {
            None => mover,
            Some(round) => round.seen(mover, mine, who),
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
        if let Some(round) = &self.around {
            let mine_on = round.spots[mine];
            let (from, wide) = match &mine_on {
                None => (me.mover.position, 1.0),
                Some(spot) => (spot.map, WIDEST),
            };
            self.squares.near(from, far * wide, |other, aside| {
                let who = round.who[other.who as usize];
                let away = match (&round.spots[who as usize], &mine_on) {
                    (Some(other), Some(me)) => other.on.at.distance_squared(me.on.at),
                    _ => aside,
                };
                if who as usize != mine
                    && away < far * far
                    && (other.what - me.floor).abs() < me.height
                {
                    near.add(who, away);
                }
                near.away[MOST - 1] * wide * wide
            });
            return near;
        }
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

    /// How those who ask go on. `wall` is asked for the way from the
    /// nearest wall to someone in a crowd.
    pub fn steer(&self, asks: &[Ask], wall: impl Fn(&Ask) -> Option<DVec2>, told: &mut [Steered]) {
        let mut tight = [0; WIDE];
        let mut waiting = 0;
        for (index, ask) in asks.iter().enumerate() {
            if ask.wanted != DVec2::ZERO && self.is_tight(ask) {
                tight[waiting] = index;
                waiting += 1;
                if waiting == WIDE {
                    self.think(asks, &tight, &wall, told);
                    waiting = 0;
                }
            } else {
                told[index] = Steered {
                    velocity: self.reckon(ask),
                    shove: DVec2::ZERO,
                };
            }
        }
        if waiting > 0 {
            self.think(asks, &tight[..waiting], &wall, told);
        }
    }

    /// By the formula.
    fn reckon(&self, ask: &Ask) -> DVec2 {
        let me = &self.seen(ask.who, ask.who);
        let others = ask.near.iter().map(|(who, _)| self.seen(ask.who, who));
        patient(me, ask.wanted, ask.speed, ask.slow, others, ask.hold)
    }

    /// By the network, up to [`WIDE`] at once.
    fn think(
        &self,
        asks: &[Ask],
        who: &[usize],
        wall: &impl Fn(&Ask) -> Option<DVec2>,
        told: &mut [Steered],
    ) {
        let mut around = [Around::default(); WIDE];
        for (around, &index) in around.iter_mut().zip(who) {
            let ask = &asks[index];
            let me = &self.seen(ask.who, ask.who);
            *around = Around::new(me, ask.wanted, wall(ask));
            for (who, _) in ask.near.iter() {
                around.add(me, &self.seen(ask.who, who));
            }
        }
        for (velocity, &index) in steer::steer(&around).into_iter().zip(who) {
            let ask = &asks[index];
            let me = &self.seen(ask.who, ask.who);
            let change = (velocity - me.velocity).clamp_length_max(HASTE * ask.hold);
            // Those who touch are pushed apart.
            let mut push = DVec2::ZERO;
            for (who, away) in ask.near.iter() {
                let other = &self.seen(ask.who, who);
                let over = me.radius + other.radius - away;
                if over > 0.0 {
                    push += (me.position - other.position) / away.max(1e-3) * over;
                }
            }
            told[index] = Steered {
                velocity: me.velocity + change,
                shove: push * (0.4 / ask.hold).min(8.0),
            };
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
