// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_vendor = "apple")]
#![forbid(unsafe_code)]

pub struct Queue(());

impl Queue {
    pub fn main() -> Self {
        Self(())
    }

    pub fn exec_sync<F, R>(&self, work: F) -> R
    where
        F: FnOnce() -> R + Send,
        R: Send,
    {
        dispatch2::run_on_main(|_| work())
    }
}
