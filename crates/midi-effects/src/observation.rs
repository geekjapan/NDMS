// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering, fence},
};

use crate::MidiEffectKind;

/// Each retry means a whole block was published during a copy that takes under a microsecond.
const READ_TRIES: usize = 16;

struct Bank {
    count: AtomicU32,
    values: Box<[AtomicU32]>,
}

struct Readback {
    kind: MidiEffectKind,
    restart: AtomicBool,
    /// Completed publications. The low bit selects the bank to read while the next is filled.
    published: AtomicU32,
    banks: [Bank; 2],
    input: AtomicI32,
    output: AtomicI32,
}

impl Readback {
    fn bank(&self, publication: u32) -> &Bank {
        &self.banks[(publication & 1) as usize]
    }
}

/// A control-side handle for a single prepared MIDI effect.
#[derive(Clone)]
pub struct MidiEffectObserver(Arc<Readback>);

impl MidiEffectObserver {
    pub(crate) fn new(kind: MidiEffectKind, capacity: usize) -> Self {
        Self(Arc::new(Readback {
            kind,
            restart: AtomicBool::new(false),
            published: AtomicU32::new(0),
            banks: [(); 2].map(|()| Bank {
                count: AtomicU32::new(0),
                values: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            }),
            input: AtomicI32::new(-1),
            output: AtomicI32::new(-1),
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
        self.0.input.store(input, Ordering::Relaxed);
        self.0.output.store(output, Ordering::Relaxed);
        let next = self.0.published.load(Ordering::Relaxed).wrapping_add(1);
        let bank = self.0.bank(next);
        // A reader that sees any of these values also sees that its bank is no longer current.
        fence(Ordering::Release);
        for (slot, value) in bank.values.iter().zip(values) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        bank.count.store(values.len() as u32, Ordering::Relaxed);
        self.0.published.store(next, Ordering::Release);
    }

    pub fn scope(&self, output: &mut [f32]) -> usize {
        for _ in 0..READ_TRIES {
            let current = self.0.published.load(Ordering::Acquire);
            let bank = self.0.bank(current);
            let capacity = output.len();
            let count = bank.count.load(Ordering::Relaxed) as usize;
            let get = |index: usize| f32::from_bits(bank.values[index].load(Ordering::Relaxed));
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
            fence(Ordering::Acquire);
            if self.0.published.load(Ordering::Relaxed) == current {
                return copied;
            }
        }
        0
    }
}
