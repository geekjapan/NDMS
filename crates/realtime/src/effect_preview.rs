// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use ndms_engine::{EffectTarget, EffectTouch, Renderer};

const IDLE: u32 = f32::NAN.to_bits();

pub(super) struct Previews {
    changed: AtomicBool,
    /// One bit per value. Racks offer thousands of controls, but a gesture moves only a few.
    dirty: Box<[AtomicU64]>,
    values: Box<[AtomicU32]>,
}

pub(super) struct Writer {
    shared: Arc<Previews>,
    controls: Vec<(EffectTarget, u32, RangeInclusive<f32>)>,
    next: Vec<u32>,
    active: bool,
}

pub(super) fn connect(renderer: &Renderer) -> (Writer, Arc<Previews>) {
    let controls: Vec<_> = renderer.effect_parameter_previews().collect();
    let count = controls.len();
    let shared = Arc::new(Previews {
        changed: AtomicBool::new(false),
        dirty: (0..count.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
        values: (0..count).map(|_| AtomicU32::new(IDLE)).collect(),
    });
    (
        Writer {
            shared: Arc::clone(&shared),
            controls,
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

    pub(super) fn replace(&mut self, values: &[EffectTouch]) {
        if !self.active && values.is_empty() {
            return;
        }
        self.next.fill(IDLE);
        self.active = false;
        for &(effect, parameter, value) in values {
            if let Some(index) = self.controls.iter().position(|(id, param, range)| {
                *id == effect && *param == parameter && range.contains(&value)
            }) {
                self.next[index] = value.to_bits();
                self.active = true;
            }
        }
        let mut changed = false;
        for (index, (slot, &value)) in self.shared.values.iter().zip(&self.next).enumerate() {
            if slot.load(Relaxed) != value {
                slot.store(value, Relaxed);
                self.shared.dirty[index / 64].fetch_or(1 << (index % 64), Release);
                changed = true;
            }
        }
        if changed {
            self.shared.changed.store(true, Release);
        }
    }
}

impl Previews {
    pub(super) fn refresh(&self) {
        // Preserve the release sequences from the control thread's latest write.
        for word in &self.dirty {
            word.fetch_or(u64::MAX, Relaxed);
        }
        self.changed.fetch_or(true, Relaxed);
    }

    pub(super) fn is_changed(&self) -> bool {
        self.changed.load(Relaxed)
    }

    pub(super) fn apply(&self, renderer: &mut Renderer) {
        if !self.changed.load(Relaxed) || !self.changed.swap(false, Acquire) {
            return;
        }
        for (word, dirty) in self.dirty.iter().enumerate() {
            if dirty.load(Relaxed) == 0 {
                continue;
            }
            let mut bits = dirty.swap(0, Acquire);
            while bits != 0 {
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let Some(slot) = self.values.get(index) else {
                    break;
                };
                let value = slot.load(Relaxed);
                renderer.set_effect_parameter_preview(
                    index,
                    (value != IDLE).then(|| f32::from_bits(value)),
                );
            }
        }
    }
}
