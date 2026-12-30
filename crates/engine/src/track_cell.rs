// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

/// State of one track while a block renders. Whichever thread renders a track
/// is its only writer, so several tracks can render at once.
#[repr(transparent)]
pub(crate) struct TrackCell<T>(UnsafeCell<T>);

// SAFETY: shared access goes through unsafe methods whose callers keep each
// value on one thread at a time.
unsafe impl<T: Send> Sync for TrackCell<T> {}

impl<T> TrackCell<T> {
    pub fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    /// Divide exclusively borrowed tracks between threads.
    pub fn slice(values: &mut [T]) -> &[Self] {
        // SAFETY: the wrapper is transparent and the exclusive borrow lasts as
        // long as the result, as in Cell::as_slice_of_cells.
        unsafe { &*(std::ptr::from_mut(values) as *const [Self]) }
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }

    /// # Safety
    /// No other reference to the value may be in use at the same time.
    #[expect(clippy::mut_from_ref, reason = "the caller holds the track alone")]
    pub unsafe fn write(&self) -> &mut T {
        // SAFETY: guaranteed by the caller.
        unsafe { &mut *self.0.get() }
    }

    /// # Safety
    /// Nothing may write the value while the result is in use. A T that is not
    /// Sync may only have its plain data read from another thread.
    pub unsafe fn read(&self) -> &T {
        // SAFETY: guaranteed by the caller.
        unsafe { &*self.0.get() }
    }
}

/// An optional control value written by one track's thread and read by control.
#[derive(Default)]
pub(crate) struct AppliedValue(AtomicU64);

impl AppliedValue {
    const SET: u64 = 1 << 32;

    pub fn get(&self) -> Option<f32> {
        let bits = self.0.load(Relaxed);
        (bits & Self::SET != 0).then(|| f32::from_bits(bits as u32))
    }

    pub fn set(&self, value: Option<f32>) {
        let bits = value.map_or(0, |value| Self::SET | u64::from(value.to_bits()));
        self.0.store(bits, Relaxed);
    }
}
