// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Strata. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, OnceLock,
    atomic::{
        AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize,
        Ordering::{Acquire, Relaxed, Release},
        fence,
    },
};

use super::{EffectError, Frame, LAYERS, Layer, Strata};

#[derive(Default)]
pub(super) struct Slot {
    pub(super) samples: Vec<[AtomicU32; 2]>,
    start: AtomicUsize,
    written: AtomicUsize,
    gain: AtomicU32,
    muted: AtomicBool,
    status: AtomicI32,
}

impl Slot {
    pub(super) fn write(&self, index: usize, frame: Frame) {
        for (sample, value) in self.samples[index].iter().zip(frame) {
            sample.store(value.to_bits(), Relaxed);
        }
    }

    pub(super) fn sample(&self, layer: &Layer, index: usize, len: usize) -> Frame {
        if layer.written != len && (index + len - layer.start) % len >= layer.written {
            return [0.0; 2];
        }
        std::array::from_fn(|channel| f32::from_bits(self.samples[index][channel].load(Relaxed)))
    }
}

#[derive(Default)]
pub(crate) struct StrataReadback {
    pub(super) slots: [Slot; LAYERS],
    rate: u32,
    revision: AtomicUsize,
    take: AtomicUsize,
    length: AtomicUsize,
    bars: AtomicI32,
    count: AtomicUsize,
    first: AtomicBool,
    queued: AtomicBool,
    first_loop_tempo: AtomicU32,
    /// Counts changes to the layers themselves, unlike `take`, which also follows play and stop.
    content: AtomicUsize,
    saved: AtomicU64,
    saved_content: AtomicUsize,
    /// The loop that plays on in place of this one after a graph change.
    successor: OnceLock<Arc<StrataReadback>>,
}

/// Identifies a saved loop by its bytes, so that a rebuilt graph can recognize the running one.
pub(super) fn digest(state: &[u8]) -> u64 {
    state.chunks(8).fold(state.len() as u64, |hash, chunk| {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        (hash.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(0x517c_c1b7_2722_0a95)
    })
}

impl StrataReadback {
    pub(super) fn new(rate: u32, capacity: usize) -> Result<Self, EffectError> {
        let mut shared = Self {
            rate,
            ..Self::default()
        };
        for slot in &mut shared.slots {
            slot.samples.try_reserve_exact(capacity).map_err(|_| {
                EffectError::Invalid("Strata sample rate exceeds loop buffer capacity".into())
            })?;
            slot.samples.resize_with(capacity, Default::default);
        }
        Ok(shared)
    }

    pub(super) fn opened_from(&self, state: &[u8]) {
        self.saved.store(digest(state), Relaxed);
    }

    pub(super) fn content_changed(&self) {
        self.content.fetch_add(1, Relaxed);
    }

    /// Whether both hold the same saved loop, with nothing recorded since.
    pub(super) fn same_saved_loop(&self, other: &Self) -> bool {
        [self, other]
            .into_iter()
            .all(|shared| shared.saved_content.load(Acquire) == shared.content.load(Relaxed))
            && self.saved.load(Relaxed) == other.saved.load(Relaxed)
    }

    /// Point existing readers at the loop that continues here. Does not allocate.
    pub(super) fn follow(&self, successor: &Arc<Self>) {
        let _ = self.successor.set(Arc::clone(successor));
    }

    pub(crate) fn live(&self) -> &Self {
        self.successor.get().map_or(self, |next| next.live())
    }

    // Takes append to fresh slots. Invalidate old readers before a slot can be reused.
    pub(super) fn begin_edit(&self) {
        self.revision.fetch_add(1, Relaxed);
        self.take.fetch_add(1, Relaxed);
        fence(Release);
    }

    pub(super) fn publish(&self, strata: &Strata, editing: bool) {
        if !editing {
            self.revision.fetch_add(1, Relaxed);
            fence(Release);
        }
        self.queued.store(strata.command.is_some(), Relaxed);
        self.first.store(strata.first_pass(), Relaxed);
        self.first_loop_tempo
            .store(strata.first_loop_tempo, Relaxed);
        self.length.store(
            if strata.first_pass() {
                strata.recorded
            } else {
                strata.length
            },
            Relaxed,
        );
        self.bars.store(strata.loop_bars as i32, Relaxed);
        self.count.store(strata.layer_count, Relaxed);
        for (index, (slot, layer)) in self
            .slots
            .iter()
            .zip(&strata.layers[..strata.layer_count])
            .enumerate()
        {
            slot.start.store(layer.start, Relaxed);
            slot.written.store(layer.written, Relaxed);
            slot.gain.store(layer.gain.to_bits(), Relaxed);
            slot.muted.store(layer.muted, Relaxed);
            slot.status.store(
                if strata.recording() && index + 1 == strata.layer_count {
                    2
                } else {
                    layer.status
                },
                Relaxed,
            );
        }
        self.revision.fetch_add(1, Release);
    }

    // Copy only the metadata under the sequence check. The published prefix stays
    // immutable while the callback is appending to a recording.
    fn read<T>(&self, inspect: impl FnOnce(&Snapshot<'_>) -> Option<T>) -> Option<T> {
        for _ in 0..5 {
            let revision = self.revision.load(Acquire);
            if revision & 1 != 0 {
                continue;
            }
            let take = self.take.load(Relaxed);
            let state = Snapshot {
                shared: self,
                take,
                content: self.content.load(Relaxed),
                queued: self.queued.load(Relaxed),
                first_loop_tempo: self.first_loop_tempo.load(Relaxed),
                first: self.first.load(Relaxed),
                length: self.length.load(Relaxed),
                bars: self.bars.load(Relaxed),
                count: self.count.load(Relaxed),
                layers: std::array::from_fn(|i| {
                    let slot = &self.slots[i];
                    Layer {
                        start: slot.start.load(Relaxed),
                        written: slot.written.load(Relaxed),
                        gain: f32::from_bits(slot.gain.load(Relaxed)),
                        muted: slot.muted.load(Relaxed),
                        status: slot.status.load(Relaxed),
                    }
                }),
            };
            fence(Acquire);
            if revision != self.revision.load(Relaxed) {
                continue;
            }
            let result = inspect(&state);
            fence(Acquire);
            return (take == self.take.load(Relaxed))
                .then_some(result)
                .flatten();
        }
        None
    }

    pub(crate) fn wave(&self, index: i32, output: &mut [f32]) -> usize {
        self.read(|state| {
            let (layer, slot) = state.layer(index as usize)?;
            let count = output.len() as u64;
            for (i, peak) in output.iter_mut().enumerate() {
                let a = (state.length as u64 * i as u64 / count) as usize;
                let z = (state.length as u64 * (i + 1) as u64 / count) as usize;
                *peak = (a..z.max(a + 1))
                    .map(|sample| {
                        let [left, right] = slot.sample(layer, sample, state.length);
                        0.5 * (left.abs() + right.abs())
                    })
                    .fold(0.0, f32::max);
            }
            Some(output.len())
        })
        .unwrap_or(0)
    }

    pub(crate) fn audio(&self, index: usize) -> Option<(u32, Vec<Frame>)> {
        self.read(|state| {
            let (layer, slot) = state.layer(index)?;
            if layer.status == 2 {
                return None;
            }
            let frames = (0..state.length)
                .map(|i| slot.sample(layer, i, state.length))
                .collect();
            Some((self.rate, frames))
        })
    }

    pub(crate) fn status(&self) -> Option<crate::StrataStatus> {
        self.read(|state| {
            Some(crate::StrataStatus {
                take: state.take,
                layers: state.count,
                queued: state.queued,
                first_loop_tempo: state.first_loop_tempo,
                recording: state.layers[..state.count]
                    .last()
                    .is_some_and(|layer| layer.status == 2),
            })
        })
    }

    pub(crate) fn state(&self, limit: Option<usize>) -> Option<Vec<u8>> {
        let (bytes, content) = self.read(|state| {
            if state.count == 0 || (limit.is_some() && (state.first || state.length == 0)) {
                return None;
            }
            let size = 20 + state.count * (12 + state.length * 8);
            if limit.is_some_and(|max| size > max) {
                return None;
            }
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size).ok()?;
            for word in [
                1_i32,
                self.rate as i32,
                state.length as i32,
                state.bars,
                state.count as i32,
            ] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            let layers = &state.layers[..state.count];
            for layer in layers {
                bytes.extend_from_slice(&layer.gain.to_le_bytes());
                bytes.extend_from_slice(&i32::from(layer.muted).to_le_bytes());
                bytes.extend_from_slice(&layer.status.to_le_bytes());
            }
            for (layer, slot) in layers.iter().zip(&self.slots) {
                for index in 0..state.length {
                    for sample in slot.sample(layer, index, state.length) {
                        bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                }
            }
            let closed = layers.iter().all(|layer| layer.status != 2);
            Some((bytes, closed.then_some(state.content)))
        })?;
        // An unedited loop is still the one the project opened, even at another sample rate.
        if let Some(content) = content.filter(|now| *now != self.saved_content.load(Relaxed)) {
            self.saved.store(digest(&bytes), Relaxed);
            self.saved_content.store(content, Release);
        }
        Some(bytes)
    }
}

struct Snapshot<'a> {
    shared: &'a StrataReadback,
    take: usize,
    content: usize,
    queued: bool,
    first_loop_tempo: u32,
    first: bool,
    length: usize,
    bars: i32,
    count: usize,
    layers: [Layer; LAYERS],
}

impl Snapshot<'_> {
    fn layer(&self, index: usize) -> Option<(&Layer, &Slot)> {
        (index < self.count && self.length != 0)
            .then(|| (&self.layers[index], &self.shared.slots[index]))
    }
}
