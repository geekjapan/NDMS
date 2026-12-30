// SPDX-License-Identifier: AGPL-3.0-only

//! The clock behind meter ballistics and spectrum refreshes.

use std::{cell::Cell, marker::PhantomData, time::Instant};

thread_local! {
    static HELD: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(crate) fn meter_now() -> Instant {
    HELD.get().unwrap_or_else(Instant::now)
}

/// Stops the meter clock on this thread, so that a test reads the same levels however long
/// it takes to draw them. Dropping it lets the clock run again.
#[doc(hidden)]
pub struct HeldMeterClock {
    before: Option<Instant>,
    this_thread: PhantomData<*const ()>,
}

impl HeldMeterClock {
    pub fn hold() -> Self {
        Self {
            before: HELD.replace(Some(meter_now())),
            this_thread: PhantomData,
        }
    }
}

impl Drop for HeldMeterClock {
    fn drop(&mut self) {
        HELD.set(self.before);
    }
}
