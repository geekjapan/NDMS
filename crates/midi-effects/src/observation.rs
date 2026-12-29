// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
};

use crate::MidiEffectKind;

/// A publication takes under a microsecond, so later tries only wait out a preempted writer.
const READ_TRIES: usize = 64;

struct Readback {
    kind: MidiEffectKind,
    restart: AtomicBool,
    revision: AtomicU32,
    count: AtomicU32,
    input: AtomicI32,
    output: AtomicI32,
    values: Box<[AtomicU32]>,
}

/// A control-side handle for a single prepared MIDI effect.
#[derive(Clone)]
pub struct MidiEffectObserver(Arc<Readback>);

impl MidiEffectObserver {
    pub(crate) fn new(kind: MidiEffectKind, capacity: usize) -> Self {
        Self(Arc::new(Readback {
            kind,
            restart: AtomicBool::new(false),
            revision: AtomicU32::new(0),
            count: AtomicU32::new(0),
            input: AtomicI32::new(-1),
            output: AtomicI32::new(-1),
            values: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
        }))
    }

    pub fn command(&self, command: i32) {
        if self.0.kind == MidiEffectKind::Arpeggiator && command == 1 {
            self.0.restart.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn take_restart(&self) -> bool {
        self.0.restart.swap(false, Ordering::Relaxed)
    }

    pub fn last_in(&self) -> i32 {
        self.0.input.load(Ordering::Relaxed)
    }

    pub fn last_out(&self) -> i32 {
        self.0.output.load(Ordering::Relaxed)
    }

    pub(crate) fn publish(&self, input: i32, output: i32, values: &[f32]) {
        self.0.revision.fetch_add(1, Ordering::SeqCst);
        self.0.input.store(input, Ordering::Relaxed);
        self.0.output.store(output, Ordering::Relaxed);
        for (slot, value) in self.0.values.iter().zip(values) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        self.0.count.store(values.len() as u32, Ordering::Relaxed);
        self.0.revision.fetch_add(1, Ordering::SeqCst);
    }

    pub fn scope(&self, output: &mut [f32]) -> usize {
        for attempt in 0..READ_TRIES {
            if attempt > 2 {
                std::thread::yield_now();
            }
            let before = self.0.revision.load(Ordering::SeqCst);
            if before & 1 != 0 {
                continue;
            }
            let capacity = output.len();
            let count = self.0.count.load(Ordering::Relaxed) as usize;
            let get = |index: usize| f32::from_bits(self.0.values[index].load(Ordering::Relaxed));
            let copied = match self.0.kind {
                MidiEffectKind::Arpeggiator | MidiEffectKind::Chord if capacity < 4 => 0,
                MidiEffectKind::Scale if capacity < 8 => 0,
                MidiEffectKind::Chord if count >= 4 => {
                    let available = (count - 4) / 2;
                    let n = available.min((capacity - 4) / 2);
                    for (index, out) in output[..3].iter_mut().enumerate() {
                        *out = get(index);
                    }
                    output[3] = n as f32;
                    for index in 0..n {
                        output[4 + index] = get(4 + index);
                        output[4 + n + index] = get(4 + available + index);
                    }
                    4 + 2 * n
                }
                kind => {
                    let len = match kind {
                        MidiEffectKind::Velocity if capacity < 25 => capacity.min(24) & !1,
                        MidiEffectKind::Random if capacity < 13 => capacity.min(10),
                        MidiEffectKind::Random => 13 + ((capacity - 13) / 8) * 8,
                        _ => capacity,
                    }
                    .min(count);
                    for (index, out) in output[..len].iter_mut().enumerate() {
                        *out = get(index);
                    }
                    if kind == MidiEffectKind::Arpeggiator && len >= 4 {
                        output[3] = (len - 4) as f32;
                    }
                    len
                }
            };
            std::sync::atomic::fence(Ordering::SeqCst);
            if self.0.revision.load(Ordering::SeqCst) == before {
                return copied;
            }
        }
        0
    }
}
