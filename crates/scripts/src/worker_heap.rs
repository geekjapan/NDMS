// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

use rquickjs::allocator::{Allocator, RustAllocator};

#[derive(Clone)]
pub(super) struct LimitedHeap {
    allocated: Rc<Cell<usize>>,
    limit: usize,
    pub exceeded: Rc<Cell<bool>>,
}

impl LimitedHeap {
    pub fn new(limit: usize) -> Self {
        Self {
            allocated: Rc::default(),
            limit,
            exceeded: Rc::default(),
        }
    }

    fn admit(&self, old_size: usize, size: usize) -> bool {
        let rounded_size = size.saturating_add(7) & !7;
        let fits = rounded_size <= self.limit - (self.allocated.get() - old_size);
        if !fits {
            self.exceeded.set(true);
        }
        fits
    }

    fn record(&mut self, ptr: *mut u8, old_size: usize) -> *mut u8 {
        if ptr.is_null() {
            self.exceeded.set(true);
        } else {
            // Only a successful RustAllocator allocation reaches this branch.
            self.allocated
                .set(self.allocated.get() - old_size + unsafe { RustAllocator::usable_size(ptr) });
        }
        ptr
    }
}

// Allocation and pointer metadata both belong to RustAllocator.
unsafe impl Allocator for LimitedHeap {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.admit(0, size) {
            return ptr::null_mut();
        }
        self.record(RustAllocator.alloc(size), 0)
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if !self.admit(0, count.saturating_mul(size)) {
            return ptr::null_mut();
        }
        self.record(RustAllocator.calloc(count, size), 0)
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        unsafe {
            self.allocated
                .set(self.allocated.get() - RustAllocator::usable_size(ptr));
            RustAllocator.dealloc(ptr);
        }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, size: usize) -> *mut u8 {
        let old_size = unsafe { RustAllocator::usable_size(ptr) };
        if !self.admit(old_size, size) {
            return ptr::null_mut();
        }
        self.record(unsafe { RustAllocator.realloc(ptr, size) }, old_size)
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        unsafe { RustAllocator::usable_size(ptr) }
    }
}
