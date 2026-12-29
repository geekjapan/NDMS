// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use ndms_engine::{EffectId, Renderer};

const IDLE: u32 = f32::NAN.to_bits();

pub(super) struct Previews {
    changed: AtomicBool,
    values: Box<[AtomicU32]>,
}

pub(super) struct Writer {
    shared: Arc<Previews>,
    controls: Vec<(EffectId, u32, RangeInclusive<f32>)>,
    next: Vec<u32>,
    active: bool,
}

pub(super) fn connect(renderer: &Renderer) -> (Writer, Arc<Previews>) {
    let controls: Vec<_> = renderer.effect_parameter_previews().collect();
    let count = controls.len();
    let shared = Arc::new(Previews {
        changed: AtomicBool::new(false),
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

    pub(super) fn replace(&mut self, values: &[(EffectId, u32, f32)]) {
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
        for (slot, &value) in self.shared.values.iter().zip(&self.next) {
            if slot.load(Relaxed) != value {
                slot.store(value, Relaxed);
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
        // Preserve the release sequence from the control thread's latest write.
        self.changed.fetch_or(true, Relaxed);
    }

    pub(super) fn is_changed(&self) -> bool {
        self.changed.load(Relaxed)
    }

    pub(super) fn apply(&self, renderer: &mut Renderer) {
        if !self.changed.load(Relaxed) || !self.changed.swap(false, Acquire) {
            return;
        }
        for (index, slot) in self.values.iter().enumerate() {
            let bits = slot.load(Relaxed);
            renderer
                .set_effect_parameter_preview(index, (bits != IDLE).then(|| f32::from_bits(bits)));
        }
    }
}
