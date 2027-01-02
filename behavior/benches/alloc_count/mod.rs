//! Counts what this thread allocates, for the measurements.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static COUNT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

fn note(bytes: usize) {
    let _ = COUNT.try_with(|count| {
        let (times, all) = count.get();
        count.set((times + 1, all + bytes as u64));
    });
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note(size);
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// What `run` allocated: how often and how many bytes, growing included.
pub fn allocated<T>(run: impl FnOnce() -> T) -> (T, u64, u64) {
    let (times, bytes) = COUNT.with(Cell::get);
    let out = run();
    let (after, all) = COUNT.with(Cell::get);
    (out, after - times, all - bytes)
}
