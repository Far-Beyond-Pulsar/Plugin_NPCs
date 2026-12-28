//! Where a game builds its tiles: on half of the background pool, one thread at
//! least. The shapes of colliders are made on that pool too, and bodies wait for
//! those. The tiles somebody dug in and all others share these threads, and what
//! was dug goes first.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use parking_lot::Mutex;

use super::{Done, For, Reader, Work, make_and_send};

/// What the tiles of one job have in common. Who waits for the job sees that it
/// is over when this is gone.
pub(super) struct Job {
    pub bodies: Vec<For>,
    pub ground: Reader,
    pub send: Sender<Done>,
}

#[derive(Default)]
struct Queue {
    dug: VecDeque<(Work, Arc<Job>)>,
    others: VecDeque<(Work, Arc<Job>)>,
    /// The threads at work.
    lanes: usize,
}

#[derive(Clone, Default)]
pub(super) struct Lanes(Arc<Mutex<Queue>>);

impl Lanes {
    pub fn build(&self, work: Vec<Work>, job: Job, dug: bool) {
        let job = Arc::new(job);
        let work = work.into_iter().map(|work| (work, job.clone()));
        {
            let mut queue = self.0.lock();
            if dug {
                queue.dug.extend(work);
            } else {
                queue.others.extend(work);
            }
        }
        let lanes = self.clone();
        // On the pool, which knows how many threads it has.
        editor_task_queue::pools::spawn_background(move || {
            let most = (rayon::current_num_threads() / 2).max(1);
            lanes.fill(most);
        });
    }

    /// Start threads until there are `most`, or one for each tile.
    fn fill(&self, most: usize) {
        let new = {
            let mut queue = self.0.lock();
            let tiles = queue.dug.len() + queue.others.len();
            let new = tiles.min(most.saturating_sub(queue.lanes));
            queue.lanes += new;
            new
        };
        for _ in 0..new {
            let lanes = self.clone();
            editor_task_queue::pools::spawn_background(move || lanes.work());
        }
    }

    fn work(&self) {
        while let Some((work, job)) = self.next() {
            // A tile that panics is one less, and the others are built.
            let make = std::panic::AssertUnwindSafe(|| {
                make_and_send(&work, &job.bodies, &job.ground, &job.send)
            });
            match std::panic::catch_unwind(make) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!("{error}"),
                Err(_) => {
                    let (body, key) = (work.body, work.key);
                    tracing::warn!("{key:?} of the navmesh of body {body} could not be built");
                }
            }
        }
    }

    /// The next tile. Without one the thread that asks is done.
    fn next(&self) -> Option<(Work, Arc<Job>)> {
        let mut queue = self.0.lock();
        let next = queue.dug.pop_front().or_else(|| queue.others.pop_front());
        if next.is_none() {
            queue.lanes -= 1;
        }
        next
    }
}
