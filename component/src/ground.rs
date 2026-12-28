//! The ground other plugins give, as a terrain that can be dug is: column by
//! column, through the engine's contract ([`pulsar_solids`]). A source whose
//! things are components with colliders is left to [`crate::solids`].

use std::sync::Arc;

use npcs_nav::{Columns, Grid, TileKey, columns};
use pulsar_scenedb::{Entity, World};
use pulsar_solids::round::RoundArea;
use pulsar_solids::{ColumnArea, Footing, Region, SolidColumns, SolidSource};

use crate::planets::Planets;

struct Source {
    of: &'static str,
    id: u64,
    source: Arc<dyn SolidSource>,
    /// The planet whose ground it is, all the way round.
    planet: Option<Entity>,
    /// Which changes were heard.
    cursor: u64,
}

impl Source {
    /// Where it changed since it was last asked.
    fn changes(&mut self, out: &mut Vec<Region>) {
        self.cursor = match self.planet {
            Some(_) => self.source.block_changes(self.cursor, out),
            None => self.source.changes(self.cursor, out),
        };
    }

    /// One whose ground is still on its way may be another each time it is asked
    /// for. If that is all that is new, follow the one it is `now`.
    fn comes_as(&mut self, now: &Arc<dyn SolidSource>) -> bool {
        if self.source.coming().is_none() {
            return false;
        }
        (self.source, self.cursor) = (now.clone(), 0);
        // What it says now is no news, as long as there is no ground after it.
        self.changes(&mut Vec::new());
        now.coming().is_some()
    }
}

/// The scene's ground.
#[derive(Default)]
pub struct Ground {
    sources: Vec<Source>,
}

impl Ground {
    /// Whether a planet, or the level, has any.
    pub fn has(&self, planet: Option<Entity>) -> bool {
        self.sources.iter().any(|known| known.planet == planet)
    }

    /// Follow the scene, adding where the ground is another one now: in the
    /// level, or in the frame of a planet.
    pub fn follow(
        &mut self,
        world: &World,
        planets: &Planets,
        changed: &mut Vec<(Option<Entity>, Region)>,
    ) {
        let placed: Vec<_> = pulsar_solids::sources(world)
            .into_iter()
            .map(|(of, now)| {
                let object = now.of.map(|owner| owner.object);
                let mut all = planets.all().iter().map(|planet| planet.object);
                (of, all.find(|&planet| Some(planet) == object), now)
            })
            .collect();
        self.sources.retain_mut(|known| {
            let now = placed.iter().find(|(of, planet, now)| {
                (*of, now.id, *planet) == (known.of, known.id, known.planet)
            });
            let stays = now.is_some_and(|(.., now)| {
                Arc::ptr_eq(&now.source, &known.source) || known.comes_as(&now.source)
            });
            if !stays {
                changed.push((known.planet, Region::EVERYWHERE));
            }
            stays
        });
        for (of, planet, now) in placed {
            let known = |known: &Source| (known.of, known.id) == (of, now.id);
            if !self.sources.iter().any(known) && is_ground(&*now.source, planet.is_some()) {
                self.sources.push(Source {
                    of,
                    id: now.id,
                    source: now.source,
                    planet,
                    cursor: 0,
                });
            }
        }
        for known in &mut self.sources {
            let mut regions = Vec::new();
            known.changes(&mut regions);
            changed.extend(regions.into_iter().map(|region| (known.planet, region)));
        }
    }

    /// The ground as it is asked for off the frame.
    pub fn reader(&self) -> Reader {
        Reader(
            self.sources
                .iter()
                .map(|known| (known.planet, known.source.clone()))
                .collect(),
        )
    }
}

fn is_ground(source: &dyn SolidSource, is_planet: bool) -> bool {
    if is_planet {
        let nowhere = RoundArea {
            face: 0,
            min: [0.0; 2],
            cell: 1.0,
            size: [0; 2],
        };
        return source.round_footing(&nowhere, &mut SolidColumns::default()) != Footing::Components;
    }
    let nowhere = ColumnArea {
        min: [0.0; 2],
        cell: 1.0,
        size: [0; 2],
    };
    source.footing(&nowhere, &mut SolidColumns::default()) != Footing::Components
}

/// Reads the ground on any thread.
#[derive(Clone)]
pub struct Reader(Vec<(Option<Entity>, Arc<dyn SolidSource>)>);

impl Reader {
    /// Whether a planet, or the level, has any.
    pub fn has(&self, planet: Option<Entity>) -> bool {
        self.0.iter().any(|(on, _)| *on == planet)
    }

    /// The ground under a tile, of the level or of a planet; `None` while some
    /// of it is still loading.
    pub fn columns(&self, grid: &Grid, key: TileKey, planet: Option<Entity>) -> Option<Columns> {
        let own = self.0.iter().filter(|(on, _)| *on == planet);
        let mut own = own.map(|(_, source)| source);
        if let Some(ball) = grid.ball {
            let (face, min, cell, side) = columns::wanted_around(grid, key)?;
            let area = RoundArea {
                face,
                min,
                cell,
                size: [side; 2],
            };
            let mut solid = SolidColumns::default();
            if own.any(|source| source.round_footing(&area, &mut solid) == Footing::Loading) {
                return None;
            }
            let (mut columns, mut over) = (Columns::default(), Vec::new());
            solid.open(area.len(), |open| {
                // Over the ball's radius, as heights are on its maps.
                over.clear();
                over.extend(open.iter().map(|ends| ends.map(|end| end - ball.radius)));
                columns.push(grid, &over);
            });
            return Some(columns.swapped());
        }
        let (min, cell, side) = columns::wanted(grid, key);
        let area = ColumnArea {
            min,
            cell,
            size: [side; 2],
        };
        let mut solid = SolidColumns::default();
        if own.any(|source| source.footing(&area, &mut solid) == Footing::Loading) {
            return None;
        }
        let mut columns = Columns::default();
        solid.open(area.len(), |open| columns.push(grid, open));
        Some(columns)
    }
}
