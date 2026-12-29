// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU16, Ordering::Relaxed},
};

const RELEASED: u16 = u16::MAX;

/// A momentary, 14-bit pitch control for one instrument in a prepared graph.
/// Unlike MIDI routed through a track, it never reaches sibling chains.
/// The latest value, including release, survives a full event queue.
#[derive(Clone)]
pub struct PitchWheel(Arc<AtomicU16>);

impl PartialEq for PitchWheel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PitchWheel {}

impl PitchWheel {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicU16::new(RELEASED)))
    }

    pub fn set(&self, value: u16) {
        self.0.store(value.min(16_383), Relaxed);
    }

    /// Resume the underlying patch and MIDI state, including events received while held.
    pub fn release(&self) {
        self.0.store(RELEASED, Relaxed);
    }

    pub(crate) fn read(&self) -> Option<f32> {
        let value = self.0.load(Relaxed);
        (value != RELEASED).then(|| f32::from(value) / 16_384.0)
    }
}
