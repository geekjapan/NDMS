// SPDX-License-Identifier: AGPL-3.0-only
// Scope layouts follow Nota's instruments at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{
        AtomicU32,
        Ordering::{Relaxed, SeqCst},
        fence,
    },
};

use ndms_effects::{CpuReadback, CpuTimer, DeviceTelemetryPolicy, Frame};

use crate::{LfoPlayback, PENDULUM_SCOPE_VALUES, VoiceEngine};

const SCALAR_SCOPE_VALUES: usize = 9;
const TWIN_SCOPE_VALUES: usize = 38;
pub(crate) const RHYTHM_SCOPE_VALUES: usize = 21;
pub(crate) const AURORA_SCOPE_VALUES: usize = 10;
pub(crate) const MOSAIC_SCOPE_VALUES: usize = 138;
const MOSAIC_PEAK: usize = 6;
pub(crate) const IDLE_ENVELOPE_PAIR: [f32; 4] = [4.0, 0.0, 4.0, 0.0];

pub(crate) enum SynthScope {
    Operator { positions: [f32; 8], rate: f64 },
    Physical([f32; 22]),
    Mosaic,
    Pendulum,
    Sampler([f32; 10]),
    EnvelopePair([f32; 4]),
    Bass([f32; 6]),
    Twin([f32; TWIN_SCOPE_VALUES]),
    Consort { values: [f32; 29], rate: f64 },
    Pentad { values: [f32; 28], rate: f64 },
    Rhythm([f32; RHYTHM_SCOPE_VALUES]),
    Aurora([f32; AURORA_SCOPE_VALUES]),
    Keys([f32; SCALAR_SCOPE_VALUES]),
    Flux([f32; SCALAR_SCOPE_VALUES]),
}

impl SynthScope {
    fn publish(
        &self,
        state: &ScopeState,
        device: &dyn VoiceEngine,
        active: f32,
        [left, right]: Frame,
    ) {
        let mut consort;
        let mut pentad;
        let samples: &[f32] = match self {
            Self::Twin(values) => {
                let peak = left.max(right);
                for (i, (slot, value)) in state.values.iter().zip(values).enumerate() {
                    let v = if i == 23 {
                        if peak > 1e-9 {
                            20.0 * peak.log10()
                        } else {
                            -180.0
                        }
                    } else {
                        *value
                    };
                    slot.store(v.to_bits(), Relaxed);
                }
                return;
            }
            Self::Operator { positions, .. } => positions,
            Self::Physical(values) => values,
            Self::Mosaic => {
                if let Some(snapshot) = &state.snapshot {
                    let mut values = [0.0; MOSAIC_SCOPE_VALUES];
                    device.mosaic_scope(&mut values);
                    snapshot.publish(&values, left.max(right));
                }
                return;
            }
            Self::Pendulum => {
                if let Some(snapshot) = &state.snapshot {
                    snapshot.publish(&device.pendulum_scope(), 0.0);
                }
                return;
            }
            Self::Consort { values, .. } => {
                consort = *values;
                consort[1..4].copy_from_slice(&[active, left, right]);
                &consort
            }
            Self::Pentad { values, .. } => {
                pentad = *values;
                pentad[1] = active;
                &pentad
            }
            Self::Sampler(values) => {
                if let Some(lfo) = &state.sampler_lfo {
                    let live = device.lfo_playback(0, 0).unwrap_or_default();
                    lfo.publish(&[live.phase, live.value, live.next], 0.0);
                }
                for (index, (&value, slot)) in values.iter().zip(&state.values).enumerate() {
                    if index == 6 {
                        slot.fetch_max(left.max(right).to_bits(), Relaxed);
                    } else {
                        slot.store(value.to_bits(), Relaxed);
                    }
                }
                return;
            }
            Self::Keys(values) | Self::Flux(values) => values,
            Self::Rhythm(values) => values,
            Self::Aurora(values) => values,
            Self::EnvelopePair(values) => values,
            Self::Bass(values) => values,
        };
        if let Some(snapshot) = &state.snapshot {
            snapshot.publish(samples, 0.);
            return;
        }
        for (slot, value) in state.values.iter().zip(samples) {
            slot.store(value.to_bits(), Relaxed);
        }
    }
}

enum SnapshotFormat {
    Direct,
    Operator(Arc<crate::operator::Spectrum>),
    Physical,
}

struct SnapshotScope {
    format: SnapshotFormat,
    revision: AtomicU32,
    peak: AtomicU32,
    values: Box<[AtomicU32]>,
    peak_index: Option<usize>,
}

impl SnapshotScope {
    fn new(length: usize, peak_index: Option<usize>) -> Self {
        Self {
            format: SnapshotFormat::Direct,
            revision: AtomicU32::new(0),
            peak: AtomicU32::new(0),
            values: (0..length).map(|_| AtomicU32::new(0)).collect(),
            peak_index,
        }
    }

    fn publish(&self, values: &[f32], peak: f32) {
        self.revision.fetch_add(1, SeqCst);
        for (slot, value) in self.values.iter().zip(values) {
            slot.store(value.to_bits(), Relaxed);
        }
        if self.peak_index.is_some() {
            self.peak.fetch_max(peak.to_bits(), Relaxed);
        }
        self.revision.fetch_add(1, SeqCst);
    }

    fn read(&self, output: &mut [f32]) -> usize {
        match self.format {
            SnapshotFormat::Direct => self.read_values(output),
            SnapshotFormat::Operator(ref spectrum) => {
                let mut positions = [0.; 8];
                if self.read_values(&mut positions) != positions.len() {
                    return 0;
                }
                spectrum.read(&positions, output)
            }
            SnapshotFormat::Physical => {
                let mut values = [0.; 22];
                if self.read_values(&mut values) != values.len() {
                    return 0;
                }
                crate::physical::read_scope(values, output)
            }
        }
    }

    fn read_values(&self, output: &mut [f32]) -> usize {
        let count = output.len().min(self.values.len());
        for _ in 0..3 {
            let before = self.revision.load(SeqCst);
            if before & 1 != 0 {
                continue;
            }
            for (slot, value) in output[..count].iter_mut().zip(&self.values) {
                *slot = f32::from_bits(value.load(Relaxed));
            }
            fence(SeqCst);
            if self.revision.load(Relaxed) == before {
                if let Some(peak) = self.peak_index.and_then(|index| output.get_mut(index)) {
                    *peak = f32::from_bits(self.peak.swap(0, Relaxed));
                }
                return count;
            }
        }
        0
    }
}

struct ScopeState {
    cpu: Option<(usize, CpuReadback)>,
    length: usize,
    values: [AtomicU32; TWIN_SCOPE_VALUES],
    snapshot: Option<SnapshotScope>,
    sampler_lfo: Option<SnapshotScope>,
}

/// Shared readback for a native synth's scope.
#[derive(Clone)]
pub struct InstrumentScope(Arc<ScopeState>);

impl InstrumentScope {
    /// The Sampler's phase and held value belong to the same voice and block.
    /// Reading them separately keeps the ten-value scope and its peak latch intact.
    pub fn sampler_lfo(&self) -> Option<LfoPlayback> {
        let mut values = [0.; 3];
        let count = self.0.sampler_lfo.as_ref()?.read(&mut values);
        let [phase, value, hold] = values;
        (count == 3).then_some(LfoPlayback {
            phase,
            value,
            previous: hold,
            next: hold,
        })
    }

    pub fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        if let Some((_, cpu)) = &self.0.cpu {
            cpu.bind(policy);
        }
    }

    pub fn read(&self, output: &mut [f32]) -> usize {
        if let Some(snapshot) = &self.0.snapshot {
            return snapshot.read(output);
        }
        let count = output.len().min(self.0.length);
        for (out, value) in output[..count].iter_mut().zip(&self.0.values) {
            *out = f32::from_bits(value.load(Relaxed));
        }
        if self.0.sampler_lfo.is_some() && count > 6 {
            output[6] = f32::from_bits(self.0.values[6].swap(0, Relaxed));
        }
        if let Some((index, cpu)) = &self.0.cpu
            && *index < count
        {
            cpu.observe();
            output[*index] = cpu.read();
        }
        count
    }
}

pub(crate) struct ScopeTiming {
    readback: InstrumentScope,
    timer: Option<CpuTimer>,
}

impl ScopeTiming {
    pub(crate) fn new(scope: SynthScope, device: &mut dyn VoiceEngine) -> Self {
        let (length, cpu) = match scope {
            SynthScope::Consort { rate, values } => (values.len(), Some((4, rate))),
            SynthScope::Operator { positions, .. } => (positions.len(), None),
            SynthScope::Physical(values) => (values.len(), None),
            SynthScope::Pentad { rate, values } => (values.len(), Some((5, rate))),
            SynthScope::Keys(_) | SynthScope::Flux(_) => (SCALAR_SCOPE_VALUES, None),
            SynthScope::Rhythm(_) => (RHYTHM_SCOPE_VALUES, None),
            SynthScope::Aurora(_) => (AURORA_SCOPE_VALUES, None),
            SynthScope::Mosaic => (MOSAIC_SCOPE_VALUES, None),
            SynthScope::Pendulum => (PENDULUM_SCOPE_VALUES, None),
            SynthScope::Sampler(values) => (values.len(), None),
            SynthScope::EnvelopePair(values) => (values.len(), None),
            SynthScope::Bass(values) => (values.len(), None),
            SynthScope::Twin(_) => (TWIN_SCOPE_VALUES, None),
        };
        let readback = InstrumentScope(Arc::new(ScopeState {
            cpu: cpu.map(|(index, _)| (index, CpuReadback::default())),
            length,
            values: std::array::from_fn(|_| AtomicU32::new(0)),
            snapshot: match scope {
                SynthScope::Operator { rate, .. } => {
                    let spectrum = Arc::new(crate::operator::Spectrum::new(rate));
                    *device
                        .operator_spectrum()
                        .expect("Operator spectrum writer") = Some(spectrum.clone());
                    Some(SnapshotScope {
                        format: SnapshotFormat::Operator(spectrum),
                        ..SnapshotScope::new(length, None)
                    })
                }
                SynthScope::Physical(_) => Some(SnapshotScope {
                    format: SnapshotFormat::Physical,
                    ..SnapshotScope::new(length, None)
                }),
                SynthScope::Mosaic => Some(SnapshotScope::new(length, Some(MOSAIC_PEAK))),
                SynthScope::Pendulum => Some(SnapshotScope::new(length, None)),
                _ => None,
            },
            sampler_lfo: matches!(scope, SynthScope::Sampler(_))
                .then(|| SnapshotScope::new(3, None)),
        }));
        scope.publish(&readback.0, device, 0.0, [0.0; 2]);
        Self {
            readback,
            timer: cpu.map(|(_, rate)| CpuTimer::new(rate)),
        }
    }

    pub(crate) fn readback(&self) -> InstrumentScope {
        self.readback.clone()
    }

    pub(crate) fn begin(&mut self, frames: usize) {
        if let (Some(timer), Some((_, cpu))) = (&mut self.timer, &self.readback.0.cpu) {
            timer.begin(cpu, frames);
        }
    }

    pub(crate) fn finish(&self, device: &dyn VoiceEngine, output: &[Frame]) {
        if let (Some(timer), Some((_, cpu))) = (&self.timer, &self.readback.0.cpu) {
            timer.finish(cpu);
        }
        if let Some(scope) = device.synth_scope() {
            let active = if self.timer.is_some() {
                device.active_voices().unwrap_or_default() as f32
            } else {
                0.0
            };
            let peaks = if matches!(
                scope,
                SynthScope::Consort { .. }
                    | SynthScope::Mosaic
                    | SynthScope::Twin(_)
                    | SynthScope::Sampler(_)
            ) {
                output.iter().fold([0.0_f32; 2], |[left, right], frame| {
                    [left.max(frame[0].abs()), right.max(frame[1].abs())]
                })
            } else {
                [0.0; 2]
            };
            scope.publish(&self.readback.0, device, active, peaks);
        }
    }

    pub(crate) fn reset(&mut self, device: &dyn VoiceEngine) {
        if let (Some(timer), Some((_, cpu))) = (&mut self.timer, &self.readback.0.cpu) {
            timer.reset(cpu);
        }
        if let Some(scope) = device.synth_scope() {
            if let Some(snapshot) = &self.readback.0.snapshot {
                snapshot.peak.store(0, Relaxed);
            }
            if self.readback.0.sampler_lfo.is_some() {
                self.readback.0.values[6].store(0, Relaxed);
            }
            scope.publish(&self.readback.0, device, 0.0, [0.0; 2]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;

    use ndms_effects::DeviceTelemetryMode;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;
    use crate::Instrument;

    #[test]
    fn synth_render_publishes_cpu_in_its_native_slot_and_obeys_the_shared_policy() {
        let doc = ProjectDocument::new();
        let policy = DeviceTelemetryPolicy::default();
        for (kind, cpu_slot) in [(14, 5), (15, 4)] {
            let mut synth =
                Instrument::prepare(&doc, &json!({"instrument":{"kind":kind}}), 48_000).unwrap();
            let readback = synth.observe_synth_scope().unwrap();
            readback.bind_device_telemetry(&policy);
            let mut audio = [[0.0; 2]; 128];
            let mut scope = [f32::NAN; 20];

            synth.process(black_box(&mut audio), &[]);
            assert_eq!(readback.read(&mut scope), scope.len());
            assert_eq!(scope[cpu_slot], 0.0);
            assert_eq!(scope[cpu_slot + 2], 48_000.0);
            synth.process(black_box(&mut audio), &[]);
            readback.read(&mut scope);
            assert!(scope[cpu_slot] > 0.0);

            policy.set_mode(DeviceTelemetryMode::AlwaysOff);
            readback.read(&mut scope);
            assert_eq!(scope[cpu_slot], 0.0);
            policy.set_mode(DeviceTelemetryMode::AlwaysOn);
            synth.process(black_box(&mut audio), &[]);
            readback.read(&mut scope);
            assert!(scope[cpu_slot] > 0.0);
            policy.set_mode(DeviceTelemetryMode::OnDemand);
        }
    }
}
