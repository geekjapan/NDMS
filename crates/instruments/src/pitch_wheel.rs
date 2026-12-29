// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::Relaxed},
};

const RELEASED: u32 = u32::MAX;

/// A momentary pitch control for one instrument in a prepared graph.
/// Unlike MIDI routed through a track, it never reaches sibling chains.
/// The latest value, including release, survives a full event queue.
#[derive(Clone)]
pub struct PitchWheel(Arc<AtomicU32>);

impl PartialEq for PitchWheel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PitchWheel {}

impl PitchWheel {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicU32::new(RELEASED)))
    }

    /// Hold the wheel at `position`, from 0 at the bottom through 0.5 at rest to 1 at the top.
    pub fn set(&self, position: f32) {
        self.0.store(position.clamp(0.0, 1.0).to_bits(), Relaxed);
    }

    /// Resume the underlying patch and MIDI state, including events received while held.
    pub fn release(&self) {
        self.0.store(RELEASED, Relaxed);
    }

    pub(crate) fn read(&self) -> Option<f32> {
        let value = self.0.load(Relaxed);
        (value != RELEASED).then(|| f32::from_bits(value))
    }
}
