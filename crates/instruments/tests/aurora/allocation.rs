// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAllocator;

thread_local! {
    static COUNTS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocations, deallocations)) = counts.get() {
                counts.set(Some((allocations + 1, deallocations)));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocations, deallocations)) = counts.get() {
                counts.set(Some((allocations, deallocations + 1)));
            }
        });
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

pub fn assert_no_heap(render: impl FnOnce()) {
    COUNTS.set(Some((0, 0)));
    render();
    assert_eq!(COUNTS.replace(None), Some((0, 0)));
}
