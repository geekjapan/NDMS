// SPDX-License-Identifier: AGPL-3.0-only
// Scalar scope layouts follow Nota's Consort and Pentad at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use ndms_effects::{CpuReadback, CpuTimer, DeviceTelemetryPolicy, Frame};

use crate::VoiceEngine;

pub(crate) enum SynthScope {
    Consort {
        mode: u32,
        oversampling: usize,
        rate: f64,
    },
    Pentad {
        polyphony: usize,
        mix_peak: f32,
        oversampling: usize,
        rate: f64,
    },
}

impl SynthScope {
    fn publish(&self, state: &ScopeState, active: f32, [left, right]: Frame) {
        let [mode, mix_peak, oversampling, rate] = match *self {
            Self::Consort {
                mode,
                oversampling,
                rate,
            } => [mode as f32, 0.0, oversampling as f32, rate as f32],
            Self::Pentad {
                polyphony,
                mix_peak,
                oversampling,
                rate,
            } => [polyphony as f32, mix_peak, oversampling as f32, rate as f32],
        };
        for (slot, value) in [mode, active, left, right, mix_peak, oversampling, rate]
            .into_iter()
            .enumerate()
        {
            state.values[slot].store(value.to_bits(), Relaxed);
        }
    }
}

struct ScopeState {
    cpu: CpuReadback,
    has_mix_peak: bool,
    values: [AtomicU32; 7],
}

/// Shared readback for a native synth's scalar scope header.
#[derive(Clone)]
pub struct InstrumentScope(Arc<ScopeState>);

impl InstrumentScope {
    pub fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        self.0.cpu.bind(policy);
    }

    pub fn read(&self, output: &mut [f32]) -> usize {
        let cpu_index = 4 + usize::from(self.0.has_mix_peak);
        let count = output.len().min(cpu_index + 3);
        for (out, value) in output[..count.min(cpu_index)]
            .iter_mut()
            .zip(&self.0.values)
        {
            *out = f32::from_bits(value.load(Relaxed));
        }
        if let Some(cpu) = output.get_mut(cpu_index) {
            self.0.cpu.observe();
            *cpu = self.0.cpu.read();
        }
        if count > cpu_index + 1 {
            for (out, value) in output[cpu_index + 1..count]
                .iter_mut()
                .zip(&self.0.values[5..])
            {
                *out = f32::from_bits(value.load(Relaxed));
            }
        }
        count
    }
}

pub(crate) struct ScopeTiming {
    readback: InstrumentScope,
    timer: CpuTimer,
}

impl ScopeTiming {
    pub(crate) fn new(scope: SynthScope) -> Self {
        let (rate, has_mix_peak) = match scope {
            SynthScope::Consort { rate, .. } => (rate, false),
            SynthScope::Pentad { rate, .. } => (rate, true),
        };
        let readback = InstrumentScope(Arc::new(ScopeState {
            cpu: CpuReadback::default(),
            has_mix_peak,
            values: Default::default(),
        }));
        scope.publish(&readback.0, 0.0, [0.0; 2]);
        Self {
            readback,
            timer: CpuTimer::new(rate),
        }
    }

    pub(crate) fn readback(&self) -> InstrumentScope {
        self.readback.clone()
    }

    pub(crate) fn begin(&mut self, frames: usize) {
        self.timer.begin(&self.readback.0.cpu, frames);
    }

    pub(crate) fn finish(&self, device: &dyn VoiceEngine, output: &[Frame]) {
        self.timer.finish(&self.readback.0.cpu);
        if let Some(scope) = device.synth_scope() {
            let peaks = output.iter().fold([0.0_f32; 2], |[left, right], frame| {
                [left.max(frame[0].abs()), right.max(frame[1].abs())]
            });
            let active = device.active_voices().unwrap_or_default() as f32;
            scope.publish(&self.readback.0, active, peaks);
        }
    }

    pub(crate) fn reset(&mut self, device: &dyn VoiceEngine) {
        self.timer.reset(&self.readback.0.cpu);
        if let Some(scope) = device.synth_scope() {
            scope.publish(&self.readback.0, 0.0, [0.0; 2]);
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
            let mut scope = [f32::NAN; 8];

            synth.process(black_box(&mut audio), &[]);
            assert_eq!(readback.read(&mut scope), cpu_slot + 3);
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
