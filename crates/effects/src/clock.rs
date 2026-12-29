// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Instant;

/// The time by which readings age and repeated reads are spaced.
pub(crate) fn now() -> Instant {
    #[cfg(any(test, feature = "manual-clock"))]
    if let Some(now) = manual::NOW.get() {
        return now;
    }
    Instant::now()
}

#[cfg(any(test, feature = "manual-clock"))]
pub use manual::ManualClock;

#[cfg(any(test, feature = "manual-clock"))]
mod manual {
    use std::{
        cell::Cell,
        marker::PhantomData,
        time::{Duration, Instant},
    };

    thread_local! {
        pub(super) static NOW: Cell<Option<Instant>> = const { Cell::new(None) };
    }

    /// Stops the clock of this thread's effects and their readers while it lives, so that a test
    /// on a busy machine sees only the audio it rendered.
    pub struct ManualClock(PhantomData<*const ()>);

    impl ManualClock {
        #[expect(clippy::new_without_default, reason = "starting it changes the thread")]
        pub fn new() -> Self {
            NOW.set(Some(Instant::now()));
            Self(PhantomData)
        }

        pub fn advance(&self, by: Duration) {
            NOW.set(NOW.get().map(|now| now + by));
        }
    }

    impl Drop for ManualClock {
        fn drop(&mut self) {
            NOW.set(None);
        }
    }
}
