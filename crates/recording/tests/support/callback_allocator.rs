// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CallbackAllocator;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CallbackAllocator = CallbackAllocator;

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count_heap_operation();
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn count_heap_operation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(counted) = count.get() {
            count.set(Some(counted + 1));
        }
    });
}

pub fn count_heap_operations<T>(callback: impl FnOnce() -> T) -> (T, usize) {
    ALLOCATIONS.with(|count| count.set(Some(0)));
    let result = callback();
    let operations = ALLOCATIONS.with(|count| count.replace(None).unwrap());
    (result, operations)
}
