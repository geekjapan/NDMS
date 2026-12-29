// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering},
};

use crate::MidiEffectKind;

/// Set on the shared index while its snapshot has not been read.
const FRESH: u8 = 4;

struct Snapshot {
    count: AtomicU32,
    values: Box<[AtomicU32]>,
}

/// The renderer, the readers and `shared` each own one of the three snapshots. An exchange of
/// indices hands over a complete one, so neither side waits for the other to finish copying.
struct Readback {
    kind: MidiEffectKind,
    restart: AtomicBool,
    input: AtomicI32,
    output: AtomicI32,
    snapshots: [Snapshot; 3],
    writing: AtomicU8,
    shared: AtomicU8,
    /// Serializes control-side readers. The renderer never takes this lock.
    reading: Mutex<u8>,
}

/// A control-side handle for a single prepared MIDI effect.
#[derive(Clone)]
pub struct MidiEffectObserver(Arc<Readback>);

impl MidiEffectObserver {
    pub(crate) fn new(kind: MidiEffectKind, capacity: usize) -> Self {
        Self(Arc::new(Readback {
            kind,
            restart: AtomicBool::new(false),
            input: AtomicI32::new(-1),
            output: AtomicI32::new(-1),
            snapshots: std::array::from_fn(|_| Snapshot {
                count: AtomicU32::new(0),
                values: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
            }),
            writing: AtomicU8::new(0),
            shared: AtomicU8::new(1),
            reading: Mutex::new(2),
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
        let writing = self.0.writing.load(Ordering::Relaxed);
        let snapshot = &self.0.snapshots[usize::from(writing)];
        for (slot, value) in snapshot.values.iter().zip(values) {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        snapshot.count.store(values.len() as u32, Ordering::Relaxed);
        let returned = self.0.shared.swap(writing | FRESH, Ordering::AcqRel);
        self.0.writing.store(returned & !FRESH, Ordering::Relaxed);
    }

    /// Copies the newest complete snapshot, even while the renderer writes the next one.
    pub fn scope(&self, output: &mut [f32]) -> usize {
        let mut reading = self
            .0
            .reading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.0.shared.load(Ordering::Relaxed) & FRESH != 0 {
            *reading = self.0.shared.swap(*reading, Ordering::AcqRel) & !FRESH;
        }
        let snapshot = &self.0.snapshots[usize::from(*reading)];
        let capacity = output.len();
        let count = snapshot.count.load(Ordering::Relaxed) as usize;
        let get = |index: usize| f32::from_bits(snapshot.values[index].load(Ordering::Relaxed));
        match self.0.kind {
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_always_gets_a_whole_snapshot_while_the_renderer_publishes() {
        const VALUES: usize = crate::MIDI_SCOPE_CAPACITY;
        let observer = MidiEffectObserver::new(MidiEffectKind::Random, VALUES);
        observer.publish(-1, -1, &[0.0; VALUES]);
        let done = AtomicBool::new(false);
        let last = std::thread::scope(|threads| {
            let renderer = threads.spawn(|| {
                let mut block = 0;
                while !done.load(Ordering::Relaxed) {
                    block += 1;
                    observer.publish(-1, -1, &[block as f32; VALUES]);
                }
                block
            });
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut scope = [0.0; VALUES];
                let mut newest = 0.0;
                for _ in 0..20_000 {
                    assert_eq!(observer.scope(&mut scope), VALUES);
                    assert!(scope.iter().all(|value| *value == scope[0]));
                    assert!(scope[0] >= newest);
                    newest = scope[0];
                }
            }));
            done.store(true, Ordering::Relaxed);
            let last = renderer.join().unwrap();
            read.unwrap();
            last
        });
        let mut scope = [0.0; VALUES];
        assert_eq!(observer.scope(&mut scope), VALUES);
        assert_eq!(scope, [last as f32; VALUES]);
    }
}
