//! The ground other plugins give, as a terrain that can be dug is: column by
//! column, through the engine's contract ([`pulsar_solids`]). A source whose
//! things are components with colliders is left to [`crate::solids`].

use std::sync::Arc;

use npcs_nav::{Columns, Grid, TileKey, columns};
use pulsar_scenedb::World;
use pulsar_solids::{ColumnArea, Footing, Region, SolidColumns, SolidSource};

struct Source {
    of: &'static str,
    id: u64,
    source: Arc<dyn SolidSource>,
    /// Which changes were heard.
    cursor: u64,
}

/// The scene's ground.
#[derive(Default)]
pub struct Ground {
    sources: Vec<Source>,
}

impl Ground {
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Follow the scene, adding where the ground is another one now.
    pub fn follow(&mut self, world: &World, changed: &mut Vec<Region>) {
        let placed = pulsar_solids::sources(world);
        let before = self.sources.len();
        self.sources.retain(|known| {
            placed.iter().any(|(of, now)| {
                (*of, now.id) == (known.of, known.id) && Arc::ptr_eq(&now.source, &known.source)
            })
        });
        if self.sources.len() < before {
            changed.push(Region::EVERYWHERE);
        }
        for (of, now) in placed {
            let known = |known: &Source| (known.of, known.id) == (of, now.id);
            if !self.sources.iter().any(known) && is_ground(&*now.source) {
                self.sources.push(Source {
                    of,
                    id: now.id,
                    source: now.source,
                    cursor: 0,
                });
            }
        }
        for source in &mut self.sources {
            source.cursor = source.source.changes(source.cursor, changed);
        }
    }

    /// The ground as it is asked for off the frame.
    pub fn reader(&self) -> Reader {
        Reader(
            self.sources
                .iter()
                .map(|known| known.source.clone())
                .collect(),
        )
    }
}

fn is_ground(source: &dyn SolidSource) -> bool {
    let nowhere = ColumnArea {
        min: [0.0; 2],
        cell: 1.0,
        size: [0; 2],
    };
    source.footing(&nowhere, &mut SolidColumns::default()) != Footing::Components
}

/// Reads the ground on any thread.
#[derive(Clone)]
pub struct Reader(Vec<Arc<dyn SolidSource>>);

impl Reader {
    /// The ground under a tile; `None` while some of it is still loading.
    pub fn columns(&self, grid: &Grid, key: TileKey) -> Option<Columns> {
        let (min, cell, side) = columns::wanted(grid, key);
        let area = ColumnArea {
            min,
            cell,
            size: [side; 2],
        };
        let mut solid = SolidColumns::default();
        for source in &self.0 {
            if source.footing(&area, &mut solid) == Footing::Loading {
                return None;
            }
        }
        let mut columns = Columns::default();
        solid.open(area.len(), |open| columns.push(grid, open));
        Some(columns)
    }
}
