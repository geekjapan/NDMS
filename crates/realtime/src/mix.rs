// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use ndms_engine::{MixTarget, NodeId, Renderer};

// One independently updated value per fader. Invalid as a submitted gain or pan.
const IDLE: u32 = f32::NAN.to_bits();

pub(super) struct Previews {
    dirty: AtomicBool,
    values: Box<[AtomicU32]>,
}

pub(super) struct Writer {
    shared: Arc<Previews>,
    next: Vec<u32>,
    active: bool,
}

pub(super) fn connect(renderer: &Renderer) -> (Writer, Arc<Previews>) {
    let count = 2 + renderer.session_track_count() * 2;
    let shared = Arc::new(Previews {
        dirty: AtomicBool::new(false),
        values: (0..count).map(|_| AtomicU32::new(IDLE)).collect(),
    });
    (
        Writer {
            shared: Arc::clone(&shared),
            next: vec![IDLE; count],
            active: false,
        },
        shared,
    )
}

impl Writer {
    pub(super) fn previews(&self) -> Arc<Previews> {
        Arc::clone(&self.shared)
    }

    pub(super) fn replace(&mut self, values: &[(MixTarget, f32)]) -> bool {
        if !self.active && values.is_empty() {
            return true;
        }
        self.next.fill(IDLE);
        let tracks = (self.next.len() - 2) / 2;
        for &(target, value) in values {
            let index = match target {
                MixTarget::Volume(NodeId::Master)
                    if (0.0..=ndms_engine::MAX_MASTER_VOLUME).contains(&f64::from(value)) =>
                {
                    0
                }
                MixTarget::Pan(NodeId::Master) if (-1.0..=1.0).contains(&value) => 1,
                MixTarget::Volume(NodeId::Track(i))
                    if i < tracks && (0.0..=1.5).contains(&value) =>
                {
                    2 + i * 2
                }
                MixTarget::Pan(NodeId::Track(i)) if i < tracks && (-1.0..=1.0).contains(&value) => {
                    3 + i * 2
                }
                _ => return false,
            };
            self.next[index] = value.to_bits();
        }
        self.active = !values.is_empty();
        let mut changed = false;
        for (slot, &value) in self.shared.values.iter().zip(&self.next) {
            if slot.load(Relaxed) != value {
                slot.store(value, Relaxed);
                changed = true;
            }
        }
        if changed {
            self.shared.dirty.store(true, Release);
        }
        true
    }
}

impl Previews {
    pub(super) fn refresh(&self) {
        // Preserve the release sequence from the control thread's latest write.
        self.dirty.fetch_or(true, Relaxed);
    }

    pub(super) fn apply(&self, renderer: &mut Renderer) {
        if !self.dirty.load(Relaxed) || !self.dirty.swap(false, Acquire) {
            return;
        }
        for (index, slot) in self.values.iter().enumerate() {
            let target = match index {
                0 => MixTarget::Volume(NodeId::Master),
                1 => MixTarget::Pan(NodeId::Master),
                i if i % 2 == 0 => MixTarget::Volume(NodeId::Track(i / 2 - 1)),
                i => MixTarget::Pan(NodeId::Track(i / 2 - 1)),
            };
            let bits = slot.load(Relaxed);
            let result = renderer.preview_mix(target, (bits != IDLE).then(|| f32::from_bits(bits)));
            debug_assert!(result.is_ok());
        }
    }
}
