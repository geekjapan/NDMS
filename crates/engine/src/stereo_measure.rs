// SPDX-License-Identifier: AGPL-3.0-only
// Stereo smoothing and derivation follow Nota's EngineHistory.cpp and Track.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::TryReserveError,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering, fence},
    },
};

use ndms_mixer::NodeId;

/// A smoothed post-fader stereo measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoMeasure {
    pub level_db: f32,
    pub balance: f32,
    pub width: f32,
    pub correlation: f32,
}

impl Default for StereoMeasure {
    fn default() -> Self {
        Self::from_energy([0.0; 3])
    }
}

impl StereoMeasure {
    fn from_energy([left, right, cross]: [f32; 3]) -> Self {
        let left = f64::from(left.max(0.0));
        let right = f64::from(right.max(0.0));
        let sum = left + right;
        let (level_db, balance) = if sum > 1e-20 {
            (
                (10.0 * (sum * 0.5).log10()) as f32,
                (right.sqrt().atan2(left.sqrt()) * (4.0 / std::f64::consts::PI) - 1.0) as f32,
            )
        } else {
            (-200.0, 0.0)
        };
        let correlation = if left > 1e-12 && right > 1e-12 {
            (f64::from(cross) / (left * right).sqrt()).clamp(-1.0, 1.0) as f32
        } else {
            0.0
        };
        Self {
            level_db,
            balance,
            width: (1.0 - correlation).clamp(0.0, 1.0),
            correlation,
        }
    }
}

/// Shared visibility switch for a live stereo monitor. Reopening starts a fresh measurement.
#[derive(Clone, Default)]
pub struct StereoMeasureGate(Arc<AtomicU32>);

impl StereoMeasureGate {
    pub fn set_enabled(&self, enabled: bool) {
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |epoch| {
                (epoch & 1 != u32::from(enabled)).then(|| epoch.wrapping_add(1))
            });
    }

    fn epoch(&self) -> Option<u32> {
        let epoch = self.0.load(Ordering::Relaxed);
        (epoch & 1 != 0).then_some(epoch)
    }
}

fn active_epoch(gate: Option<&StereoMeasureGate>) -> Option<u32> {
    gate.map_or(Some(0), StereoMeasureGate::epoch)
}

#[derive(Default)]
struct Energy {
    sequence: AtomicU32,
    epoch: AtomicU32,
    values: [AtomicU32; 3],
}

impl Energy {
    fn read(&self, epoch: u32) -> Option<StereoMeasure> {
        for _ in 0..4 {
            let before = self.sequence.load(Ordering::Acquire);
            if before & 1 == 0 {
                let measurement_epoch = self.epoch.load(Ordering::Relaxed);
                let values = self
                    .values
                    .each_ref()
                    .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
                fence(Ordering::Acquire);
                if self.sequence.load(Ordering::Relaxed) == before {
                    return (measurement_epoch == epoch)
                        .then(|| StereoMeasure::from_energy(values));
                }
            }
        }
        None
    }

    fn fold(&self, frames: &[[f32; 2]], sample_rate: f64, clamp: bool, epoch: u32) {
        if frames.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
            return;
        }
        let sums = if ndms_media::is_silent(frames) {
            [0.0; 3]
        } else if clamp {
            moments::<true>(frames)
        } else {
            moments::<false>(frames)
        };
        let count = frames.len() as f64;
        let step = (1.0 - (-count / (0.3 * sample_rate)).exp()) as f32;
        self.sequence.fetch_add(1, Ordering::AcqRel);
        let same_epoch = self.epoch.load(Ordering::Relaxed) == epoch;
        if !same_epoch {
            self.epoch.store(epoch, Ordering::Relaxed);
        }
        for (slot, sum) in self.values.iter().zip(sums) {
            let old = if same_epoch {
                f32::from_bits(slot.load(Ordering::Relaxed))
            } else {
                0.0
            };
            let mean = (sum / count) as f32;
            let value = old + step * (mean - old);
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        self.sequence.fetch_add(1, Ordering::Release);
    }
}

#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
fn scalar_moments<const CLAMP: bool>(frames: &[[f32; 2]]) -> [f64; 3] {
    let clean = |value: f32| {
        if !value.is_finite() {
            0.0
        } else if CLAMP {
            f64::from(value.clamp(-1.0, 1.0))
        } else {
            f64::from(value)
        }
    };
    let mut sums = [0.0_f64; 3];
    for &[left, right] in frames {
        let (left, right) = (clean(left), clean(right));
        sums[0] += left * left;
        sums[1] += right * right;
        sums[2] += left * right;
    }
    sums
}

#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
fn moments<const CLAMP: bool>(frames: &[[f32; 2]]) -> [f64; 3] {
    scalar_moments::<CLAMP>(frames)
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
fn moments<const CLAMP: bool>(frames: &[[f32; 2]]) -> [f64; 3] {
    use std::arch::aarch64::*;

    // The two lanes represent channels. Each accumulator still advances in frame order.
    let mut squares = unsafe { vdupq_n_f64(0.0) };
    let mut cross = 0.0;
    for frame in frames {
        // NEON is a compile-time target feature, and the loaded array has two f32 values.
        unsafe {
            let sample = vld1_f32(frame.as_ptr());
            let magnitude = vand_u32(vreinterpret_u32_f32(sample), vdup_n_u32(0x7fff_ffff));
            let finite = vclt_u32(magnitude, vdup_n_u32(f32::INFINITY.to_bits()));
            let clean = vbsl_f32(finite, sample, vdup_n_f32(0.0));
            let clean = if CLAMP {
                vmax_f32(vdup_n_f32(-1.0), vmin_f32(vdup_n_f32(1.0), clean))
            } else {
                clean
            };
            let pair = vcvt_f64_f32(clean);
            squares = vaddq_f64(squares, vmulq_f64(pair, pair));
            cross += vgetq_lane_f64::<0>(pair) * vgetq_lane_f64::<1>(pair);
        }
    }
    unsafe {
        [
            vgetq_lane_f64::<0>(squares),
            vgetq_lane_f64::<1>(squares),
            cross,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_moments_preserve_the_scalar_accumulation_order() {
        let limits = [
            0.0,
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::MIN_POSITIVE,
            -f32::from_bits(1),
            f32::MAX,
            -3.0,
            1.1,
            -0.75,
        ];
        let frames = std::array::from_fn::<_, 257, _>(|i| {
            [limits[i % limits.len()], limits[(i * 7 + 1) % limits.len()]]
        });
        for len in [0, 1, 3, 128, frames.len()] {
            let frames = &frames[..len];
            assert_eq!(
                moments::<false>(frames).map(f64::to_bits),
                scalar_moments::<false>(frames).map(f64::to_bits)
            );
            assert_eq!(
                moments::<true>(frames).map(f64::to_bits),
                scalar_moments::<true>(frames).map(f64::to_bits)
            );
        }
    }
}

/// The final audible Master meter. Supply one writer per audio output.
#[derive(Clone, Default)]
pub struct StereoMaster {
    energy: Arc<Energy>,
    gate: Option<StereoMeasureGate>,
}

impl StereoMaster {
    pub fn with_gate(gate: StereoMeasureGate) -> Self {
        Self {
            gate: Some(gate),
            ..Self::default()
        }
    }

    pub fn is_enabled(&self) -> bool {
        active_epoch(self.gate.as_ref()).is_some()
    }

    pub fn measure(&self) -> Option<StereoMeasure> {
        self.energy.read(active_epoch(self.gate.as_ref())?)
    }

    /// Fold a post-mix output block after any monitors and preview voices are mixed.
    pub fn observe(&self, output: &[[f32; 2]], sample_rate: impl Into<f64>) {
        if let Some(epoch) = active_epoch(self.gate.as_ref()) {
            self.energy.fold(output, sample_rate.into(), true, epoch);
        }
    }
}

/// Read post-fader coefficients without locking the audio callback.
pub struct StereoReadback {
    tracks: Box<[Energy]>,
    master: StereoMaster,
    external_master: bool,
    gate: Option<StereoMeasureGate>,
}

impl StereoReadback {
    pub(crate) fn new(
        count: usize,
        external_master: Option<StereoMaster>,
        gate: Option<StereoMeasureGate>,
    ) -> Result<Self, TryReserveError> {
        let mut tracks = Vec::new();
        tracks.try_reserve_exact(count)?;
        tracks.resize_with(count, Energy::default);
        let supplied = external_master.is_some();
        let master = external_master.unwrap_or_else(|| {
            gate.clone()
                .map_or_else(StereoMaster::default, StereoMaster::with_gate)
        });
        Ok(Self {
            tracks: tracks.into_boxed_slice(),
            master,
            gate,
            external_master: supplied,
        })
    }

    pub fn measure(&self, node: NodeId) -> Option<StereoMeasure> {
        match node {
            NodeId::Track(index) => self
                .tracks
                .get(index)?
                .read(active_epoch(self.gate.as_ref())?),
            NodeId::Master => self.master.measure(),
        }
    }

    pub(crate) fn observe_track(&self, track: usize, frames: &[[f32; 2]], rate: f64) {
        if let Some(epoch) = active_epoch(self.gate.as_ref())
            && let Some(energy) = self.tracks.get(track)
        {
            energy.fold(frames, rate, false, epoch);
        }
    }

    pub(crate) fn observe_internal_master(&self, output: &[[f32; 2]], rate: f64) {
        if !self.external_master {
            self.master.observe(output, rate);
        }
    }
}
