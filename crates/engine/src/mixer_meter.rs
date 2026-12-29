// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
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

struct Pcm {
    frames: Box<[AtomicU64]>,
    written: AtomicUsize,
    consumed: AtomicUsize,
    overflowed: AtomicBool,
}

#[derive(Default)]
struct ChannelReader {
    epoch: u32,
    history: [TruePeakMeter; 2],
}

const EPOCH_MARKER: u32 = f32::NAN.to_bits();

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
                consumed: AtomicUsize::new(0),
                overflowed: AtomicBool::new(false),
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
        let pcm = &self.shared.channels[channel];
        let previous_epoch = &mut self.epochs[channel];
        let marker = *previous_epoch != epoch;
        if pcm.push(frames, marker.then_some(epoch)) {
            *previous_epoch = epoch;
        } else {
            *previous_epoch = 0;
        }
    }
}

impl Pcm {
    fn push(&self, frames: &[Frame], epoch: Option<u32>) -> bool {
        if self.overflowed.load(Ordering::Acquire) {
            return false;
        }
        let written = self.written.load(Ordering::Relaxed);
        let used = written.wrapping_sub(self.consumed.load(Ordering::Acquire));
        let count = frames.len() + usize::from(epoch.is_some());
        if count > self.frames.len() - used {
            self.overflowed.store(true, Ordering::Release);
            return false;
        }
        let mask = self.frames.len() - 1;
        let mut cursor = written;
        // PCM sanitization reserves the NaN word for a restart marker.
        if let Some(epoch) = epoch {
            self.frames[cursor & mask].store(
                u64::from(epoch) << 32 | u64::from(EPOCH_MARKER),
                Ordering::Relaxed,
            );
            cursor = cursor.wrapping_add(1);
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
        true
    }

    fn drain(
        &self,
        reader: &mut ChannelReader,
        epoch: u32,
        coefficients: &TruePeakCoeffs,
    ) -> Option<MixerLevel> {
        let overflowed = self.overflowed.load(Ordering::Acquire);
        let written = self.written.load(Ordering::Acquire);
        let mut cursor = self.consumed.load(Ordering::Relaxed);
        if overflowed || epoch & 1 == 0 {
            self.consumed.store(written, Ordering::Release);
            if overflowed {
                self.overflowed.store(false, Ordering::Release);
            }
            *reader = ChannelReader::default();
            return None;
        }
        let mut level = MixerLevel::default();
        let mut squares = [0.0_f64; 2];
        let mut count = 0;
        while cursor != written {
            let bits = self.frames[cursor & (self.frames.len() - 1)].load(Ordering::Relaxed);
            cursor = cursor.wrapping_add(1);
            if bits as u32 == EPOCH_MARKER {
                let restart = (bits >> 32) as u32;
                *reader = ChannelReader {
                    epoch: restart,
                    ..ChannelReader::default()
                };
            } else if reader.epoch == epoch {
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
                count += 1;
            }
        }
        self.consumed.store(written, Ordering::Release);
        if count == 0 {
            return None;
        }
        level.rms = squares.map(|square| (square / f64::from(count)).sqrt() as f32);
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
    /// A quiet measured span reads as zero. An empty or dropped span reads as absent.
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
