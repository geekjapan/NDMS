// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use ndms_effects::{TruePeakCoeffs, TruePeakMeter, true_peak_coeffs};

use crate::{Frame, NodeId, RenderError, Renderer, routing_activity::RoutingActivityRequest};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MixerLevel {
    pub peak: Frame,
    pub rms: Frame,
    pub true_peak: Frame,
}

pub struct MixerMeterReader {
    shared: Arc<Shared>,
    channels: Vec<ChannelReader>,
    coefficients: TruePeakCoeffs,
    cue: Option<MixerLevel>,
}

pub(crate) struct MixerMeterTap {
    shared: Arc<Shared>,
    epochs: Vec<u32>,
    active: Option<u32>,
}

struct Shared {
    visibility: AtomicU32,
    request: RoutingActivityRequest,
    cue_request: RoutingActivityRequest,
    channels: Vec<Pcm>,
}

/// The newest frames of one channel. The writer never waits: a slow reader loses the oldest ones.
struct Pcm {
    frames: Box<[AtomicU64]>,
    written: AtomicUsize,
    /// The visible span being written, and where it began.
    epoch: AtomicU32,
    started: AtomicUsize,
}

#[derive(Default)]
struct ChannelReader {
    epoch: u32,
    started: usize,
    consumed: usize,
    history: [TruePeakMeter; 2],
}

impl Renderer {
    /// Capture bounded post-fader PCM. True peak is computed by the reader.
    pub fn observe_mixer_levels(&mut self) -> Result<MixerMeterReader, RenderError> {
        // Track order, then Master and the private Cue bus.
        let count = self.tracks.len() + 2;
        let capacity =
            (self.sample_rate.clamp(8_000.0, 384_000.0) as usize / 10).next_power_of_two();
        let mut channels = Vec::new();
        channels
            .try_reserve_exact(count)
            .map_err(RenderError::OutputAllocation)?;
        for _ in 0..count {
            let mut frames = Vec::new();
            frames
                .try_reserve_exact(capacity)
                .map_err(RenderError::OutputAllocation)?;
            frames.resize_with(capacity, AtomicU64::default);
            channels.push(Pcm {
                frames: frames.into_boxed_slice(),
                written: AtomicUsize::new(0),
                epoch: AtomicU32::new(0),
                started: AtomicUsize::new(0),
            });
        }
        let shared = Arc::new(Shared {
            visibility: AtomicU32::new(0),
            request: RoutingActivityRequest::default(),
            cue_request: RoutingActivityRequest::default(),
            channels,
        });
        self.mixer_meter = Some(MixerMeterTap {
            shared: shared.clone(),
            epochs: vec![0; count],
            active: None,
        });
        Ok(MixerMeterReader {
            shared,
            channels: (0..count).map(|_| ChannelReader::default()).collect(),
            coefficients: true_peak_coeffs(),
            cue: None,
        })
    }

    pub fn cue_gain(&self) -> f32 {
        self.mixer.cue_gain()
    }

    /// The device adds count-in and stopped clicks after the track and Master taps.
    pub fn observe_device_cue(&mut self, frames: &[Frame]) {
        if let Some(tap) = &mut self.mixer_meter {
            let channel = tap.epochs.len() - 1;
            let epoch = tap.shared.visibility.load(Ordering::Relaxed);
            if epoch & 1 != 0 && tap.shared.cue_request.begin(frames.len(), self.sample_rate) {
                tap.push(channel, frames, epoch);
            } else {
                tap.epochs[channel] = 0;
            }
        }
    }
}

impl MixerMeterTap {
    pub(crate) fn begin(&mut self, frames: usize, rate: f64) {
        let epoch = self.shared.visibility.load(Ordering::Relaxed);
        let active = (epoch & 1 != 0 && self.shared.request.begin(frames, rate)).then_some(epoch);
        if active.is_none() && self.active.is_some() {
            self.epochs.fill(0);
        }
        self.active = active;
    }

    pub(crate) fn observe(&mut self, node: NodeId, frames: &[Frame]) {
        if let Some(epoch) = self.active {
            let channel = match node {
                NodeId::Track(index) => index,
                NodeId::Master => self.epochs.len() - 2,
            };
            self.push(channel, frames, epoch);
        }
    }

    fn push(&mut self, channel: usize, frames: &[Frame], epoch: u32) {
        let restarted = std::mem::replace(&mut self.epochs[channel], epoch) != epoch;
        self.shared.channels[channel].push(frames, restarted.then_some(epoch));
    }
}

impl Pcm {
    fn push(&self, frames: &[Frame], restart: Option<u32>) {
        let mask = self.frames.len() - 1;
        let mut cursor = self.written.load(Ordering::Relaxed);
        if let Some(epoch) = restart {
            self.started.store(cursor, Ordering::Relaxed);
            self.epoch.store(epoch, Ordering::Release);
        }
        for frame in frames {
            let [left, right] = frame.map(|sample| {
                if sample.is_finite() {
                    sample.to_bits()
                } else {
                    0
                }
            });
            self.frames[cursor & mask]
                .store(u64::from(right) << 32 | u64::from(left), Ordering::Relaxed);
            cursor = cursor.wrapping_add(1);
        }
        self.written.store(cursor, Ordering::Release);
    }

    fn drain(
        &self,
        reader: &mut ChannelReader,
        epoch: u32,
        coefficients: &TruePeakCoeffs,
    ) -> Option<MixerLevel> {
        let written = self.written.load(Ordering::Acquire);
        if epoch & 1 == 0 || self.epoch.load(Ordering::Acquire) != epoch {
            return None;
        }
        let started = self.started.load(Ordering::Relaxed);
        if (reader.epoch, reader.started) != (epoch, started) {
            *reader = ChannelReader {
                epoch,
                started,
                consumed: started,
                ..ChannelReader::default()
            };
        }
        // The span can have begun after `written` was read.
        let behind = usize::try_from(written.wrapping_sub(reader.consumed) as isize).unwrap_or(0);
        if behind == 0 {
            return None;
        }
        // Keep clear of the frames that the next blocks overwrite. A slow interface then reads
        // the newest frames, as Nota's meters hold the last block, Track.cpp lines 98 to 103.
        let count = behind.min(self.frames.len() / 4 * 3);
        if count < behind {
            reader.history = Default::default();
        }
        reader.consumed = written;
        let mut level = MixerLevel::default();
        let mut squares = [0.0_f64; 2];
        let mut cursor = written.wrapping_sub(count);
        while cursor != written {
            let bits = self.frames[cursor & (self.frames.len() - 1)].load(Ordering::Relaxed);
            cursor = cursor.wrapping_add(1);
            let samples = [
                f32::from_bits(bits as u32),
                f32::from_bits((bits >> 32) as u32),
            ];
            for (i, sample) in samples.into_iter().enumerate() {
                level.peak[i] = level.peak[i].max(sample.abs());
                squares[i] += f64::from(sample).powi(2);
                level.true_peak[i] =
                    level.true_peak[i].max(reader.history[i].detect(sample, coefficients));
            }
        }
        level.rms = squares.map(|square| (square / count as f64).sqrt() as f32);
        Some(level)
    }
}

impl MixerMeterReader {
    pub fn set_visible(&mut self, visible: bool) {
        let epoch = self.shared.visibility.load(Ordering::Relaxed);
        if epoch & 1 != u32::from(visible) {
            self.cue = None;
            self.shared
                .visibility
                .store(epoch.wrapping_add(1), Ordering::Relaxed);
        }
    }

    /// Returns the master reading and populates track readings in graph order.
    /// A quiet measured span reads as zero, and an empty one as absent. After a long gap the
    /// reading covers the newest frames.
    pub fn poll(&mut self, tracks: &mut Vec<Option<MixerLevel>>) -> Option<MixerLevel> {
        let epoch = self.shared.visibility.load(Ordering::Relaxed);
        if epoch & 1 != 0 {
            self.shared.request.request();
            self.shared.cue_request.request();
        }
        tracks.clear();
        tracks.extend(
            self.shared
                .channels
                .iter()
                .zip(&mut self.channels)
                .map(|(pcm, reader)| pcm.drain(reader, epoch, &self.coefficients)),
        );
        self.cue = tracks.pop().flatten();
        tracks.pop().flatten()
    }

    /// The last poll's Cue bus, before the device folds a mono output.
    pub fn cue_level(&self) -> Option<MixerLevel> {
        self.cue
    }
}
