// SPDX-License-Identifier: AGPL-3.0-only
// Counts heap operations on the threads that ask for it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    pub(crate) static HEAP_OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct MeteredHeap;

#[global_allocator]
static ALLOCATOR: MeteredHeap = MeteredHeap;

fn record_heap_operation() {
    let _ = HEAP_OPERATIONS.try_with(|count| count.set(count.get().map(|count| count + 1)));
}

// SAFETY: Every operation delegates to System with its original arguments.
unsafe impl GlobalAlloc for MeteredHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_heap_operation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_heap_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}
