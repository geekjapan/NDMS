// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
use crate::IoError;
use rtrb::Consumer;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
use rtrb::{Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

/// A single consumer of interleaved native capture. Stop its input before the final drain.
pub struct InputBlocks {
    channels: usize,
    samples: Consumer<f32>,
    losses: Arc<Losses>,
}

#[derive(Default)]
struct Losses {
    discarded: AtomicU64,
    gaps: AtomicU64,
}

impl InputBlocks {
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn available_frames(&self) -> usize {
        self.samples.slots() / self.channels
    }

    /// Copies only whole frames into the destination and returns their count.
    pub fn read(&mut self, dst: &mut [f32]) -> usize {
        let frames = (dst.len() / self.channels).min(self.available_frames());
        if frames == 0 {
            return 0;
        }
        let count = frames * self.channels;
        let chunk = self.samples.read_chunk(count).expect("available samples");
        let (first, second) = chunk.as_slices();
        dst[..first.len()].copy_from_slice(first);
        dst[first.len()..count].copy_from_slice(second);
        chunk.commit_all();
        frames
    }

    /// Native frames discarded at and after the first overflow of this consumer's queue.
    pub fn lost_frames(&self) -> u64 {
        self.losses.discarded.load(Relaxed)
    }

    /// Recoverable input clock gaps filled with silence, counted once per gap.
    pub fn gap_events(&self) -> u64 {
        self.losses.gaps.load(Relaxed)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub(super) struct BlockProducer {
    samples: Producer<f32>,
    losses: Arc<Losses>,
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
impl BlockProducer {
    pub(super) fn capacity_frames(&self, channels: usize) -> u64 {
        (self.samples.buffer().capacity() / channels) as u64
    }

    pub(super) fn publish<T: Copy>(
        &mut self,
        data: &[T],
        channels: usize,
        gap: usize,
        convert: impl Fn(T) -> f32,
    ) {
        let slots = if self.losses.discarded.load(Relaxed) == 0 {
            self.samples.slots() / channels * channels
        } else {
            0
        };
        let silence = (gap * channels).min(slots);
        if gap != 0 && silence == gap * channels {
            self.losses.gaps.fetch_add(1, Relaxed);
        }
        let count = data.len().min(slots - silence);
        if silence + count != 0 {
            self.samples
                .write_chunk_uninit(silence + count)
                .expect("available sample slots")
                .fill_from_iter(
                    std::iter::repeat_n(0.0, silence)
                        .chain(data[..count].iter().copied().map(convert)),
                );
        }
        if count != data.len() {
            self.losses
                .discarded
                .fetch_add(((data.len() - count) / channels) as u64, Relaxed);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub(super) fn channel(
    channels: u16,
    capacity_frames: usize,
) -> Result<(BlockProducer, InputBlocks), IoError> {
    let channels = usize::from(channels);
    let samples = capacity_frames
        .checked_mul(channels)
        .filter(|count| (1..=4_194_304).contains(count))
        .ok_or(IoError::InputBufferSize)?;
    let (producer, consumer) = RingBuffer::new(samples);
    let losses = Arc::new(Losses::default());
    Ok((
        BlockProducer {
            samples: producer,
            losses: Arc::clone(&losses),
        },
        InputBlocks {
            channels,
            samples: consumer,
            losses,
        },
    ))
}
