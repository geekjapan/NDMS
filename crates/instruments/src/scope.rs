// SPDX-License-Identifier: AGPL-3.0-only
// Scope layouts follow Nota's instruments at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{
        AtomicBool, AtomicU32,
        Ordering::{Acquire, Relaxed, Release},
        fence,
    },
};

use ndms_effects::{CpuReadback, CpuTimer, DeviceTelemetryPolicy, Frame};

use crate::{LfoPlayback, PENDULUM_SCOPE_VALUES, VoiceEngine};

const SCALAR_SCOPE_VALUES: usize = 9;
pub const TWIN_SCOPE_VALUES: usize = 38;
pub(crate) const RHYTHM_SCOPE_VALUES: usize = 21;
pub(crate) const AURORA_SCOPE_VALUES: usize = 10;
pub const MOSAIC_SCOPE_VALUES: usize = 138;
const MOSAIC_PEAK: usize = 6;
const PART_LFOS: usize = 3;
/// Each retry means a whole block was published during a copy that takes under a microsecond.
const READ_TRIES: usize = 16;
pub(crate) const IDLE_ENVELOPE_PAIR: [f32; 4] = [4.0, 0.0, 4.0, 0.0];

pub(crate) enum SynthScope {
    Physical([f32; 22]),
    Mosaic,
    Pendulum,
    Sampler([f32; 10]),
    EnvelopePair([f32; 4]),
    Bass([f32; 6]),
    Operator(f64),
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
        if let Some((slots, wheels)) = state.wheels.as_ref().zip(device.wheels()) {
            for (slot, value) in slots.iter().zip(wheels) {
                slot.store(value.to_bits(), Relaxed);
            }
        }
        let mut consort;
        let mut pentad;
        let samples: &[f32] = match self {
            Self::Operator(_) => {
                if let Some(readback) = &state.operator {
                    device.publish_operator_scope(readback);
                }
                return;
            }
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
    Physical,
}

/// Whether a reader consumes the peak held since the last read, or leaves it for its owner.
#[derive(Clone, Copy)]
enum HeldPeak {
    Take,
    Keep,
}

impl HeldPeak {
    fn read(self, slot: &AtomicU32) -> f32 {
        f32::from_bits(match self {
            Self::Take => slot.swap(0, Relaxed),
            Self::Keep => slot.load(Relaxed),
        })
    }
}

/// The callback fills the bank readers are not using, then makes it current. A reader always has
/// a whole block to copy, even while the callback is held up partway through the next one.
struct SnapshotScope {
    format: SnapshotFormat,
    /// Completed publications. The low bit selects the current bank.
    published: AtomicU32,
    banks: [Box<[AtomicU32]>; 2],
    peak: AtomicU32,
    peak_index: Option<usize>,
}

impl SnapshotScope {
    fn new(length: usize, peak_index: Option<usize>) -> Self {
        Self {
            format: SnapshotFormat::Direct,
            published: AtomicU32::new(0),
            banks: [(); 2].map(|()| (0..length).map(|_| AtomicU32::new(0)).collect()),
            peak: AtomicU32::new(0),
            peak_index,
        }
    }

    fn publish(&self, values: &[f32], peak: f32) {
        let next = self.published.load(Relaxed).wrapping_add(1);
        self.fill(next, values);
        if self.peak_index.is_some() {
            self.peak.fetch_max(peak.to_bits(), Relaxed);
        }
        self.published.store(next, Release);
    }

    fn fill(&self, publication: u32, values: &[f32]) {
        // A reader that sees any of these values also sees that its bank is no longer current.
        fence(Release);
        for (slot, value) in self.bank(publication).iter().zip(values) {
            slot.store(value.to_bits(), Relaxed);
        }
    }

    fn bank(&self, publication: u32) -> &[AtomicU32] {
        &self.banks[(publication & 1) as usize]
    }

    fn read(&self, output: &mut [f32], held: HeldPeak) -> usize {
        match self.format {
            SnapshotFormat::Direct => self.read_values(output, held),
            SnapshotFormat::Physical => {
                let mut values = [0.; 22];
                if self.read_values(&mut values, held) != values.len() {
                    return 0;
                }
                crate::physical::read_scope(values, output)
            }
        }
    }

    fn read_values(&self, output: &mut [f32], held: HeldPeak) -> usize {
        let count = output.len().min(self.banks[0].len());
        for _ in 0..READ_TRIES {
            let current = self.published.load(Acquire);
            for (slot, value) in output[..count].iter_mut().zip(self.bank(current)) {
                *slot = f32::from_bits(value.load(Relaxed));
            }
            fence(Acquire);
            if self.published.load(Relaxed) == current {
                if let Some(peak) = self.peak_index.and_then(|index| output.get_mut(index)) {
                    *peak = held.read(&self.peak);
                }
                return count;
            }
        }
        0
    }
}

struct ScopeState {
    kind: Option<i32>,
    rendered: AtomicBool,
    operator: Option<Box<crate::operator::Readback>>,
    cpu: Option<(usize, CpuReadback)>,
    length: usize,
    values: [AtomicU32; TWIN_SCOPE_VALUES],
    snapshot: Option<SnapshotScope>,
    wheels: Option<[AtomicU32; 2]>,
    /// The peak in slot 6 holds until an editor reads it.
    latched_peak: bool,
    /// Three LFOs for each part, or one for an instrument with a single LFO.
    lfos: Box<[SnapshotScope]>,
}

impl ScopeState {
    fn publish_lfos(&self, playback: impl Fn(usize, usize) -> Option<LfoPlayback>) {
        for (index, snapshot) in self.lfos.iter().enumerate() {
            let LfoPlayback {
                phase,
                value,
                previous,
                next,
            } = playback(index / PART_LFOS, index % PART_LFOS).unwrap_or_default();
            snapshot.publish(&[phase, value, previous, next], 0.0);
        }
    }
}

fn lfo_slot(part: usize, lfo: usize) -> Option<usize> {
    (lfo < PART_LFOS).then(|| part.checked_mul(PART_LFOS)?.checked_add(lfo))?
}

/// Shared readback for a native synth's scope.
#[derive(Clone)]
pub struct InstrumentScope(Arc<ScopeState>);

impl InstrumentScope {
    /// Registered kind of the instrument publishing here. Several kinds share a scope length.
    pub fn kind(&self) -> Option<i32> {
        self.0.kind
    }

    /// Whether this instrument has published a rendered block, rather than its prepared state.
    pub fn has_rendered(&self) -> bool {
        self.0.rendered.load(Acquire)
    }

    /// The phase, value and held endpoints belong to the same voice and block.
    /// Reading them here keeps the scope values and their peak latch intact.
    pub fn lfo_playback(&self, part: usize, lfo: usize) -> Option<LfoPlayback> {
        let mut values = [0.; 4];
        let snapshot = self.0.lfos.get(lfo_slot(part, lfo)?)?;
        let count = snapshot.read(&mut values, HeldPeak::Keep);
        let [phase, value, previous, next] = values;
        (count == values.len()).then_some(LfoPlayback {
            phase,
            value,
            previous,
            next,
        })
    }

    /// The pitch and mod wheels of an instrument whose scope has no room for them in Nota.
    pub fn wheels(&self) -> Option<[f32; 2]> {
        let wheels = self.0.wheels.as_ref()?;
        Some(std::array::from_fn(|index| {
            f32::from_bits(wheels[index].load(Relaxed))
        }))
    }

    pub fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        if let Some((_, cpu)) = &self.0.cpu {
            cpu.bind(policy);
        }
    }

    /// Read for the device's own display. Clears the peak it held since the previous read
    /// and keeps the CPU meter measuring.
    pub fn read(&self, output: &mut [f32]) -> usize {
        let count = self.read_scope(output, HeldPeak::Take);
        if let Some((index, cpu)) = &self.0.cpu
            && *index < count
        {
            cpu.observe();
        }
        count
    }

    /// Read the same values for any other observer, without changing what the display shows next.
    pub fn peek(&self, output: &mut [f32]) -> usize {
        self.read_scope(output, HeldPeak::Keep)
    }

    fn read_scope(&self, output: &mut [f32], held: HeldPeak) -> usize {
        if let Some(readback) = &self.0.operator {
            return readback.read(output);
        }
        if let Some(snapshot) = &self.0.snapshot {
            return snapshot.read(output, held);
        }
        let count = output.len().min(self.0.length);
        for (out, value) in output[..count].iter_mut().zip(&self.0.values) {
            *out = f32::from_bits(value.load(Relaxed));
        }
        if self.0.latched_peak && count > 6 {
            output[6] = held.read(&self.0.values[6]);
        }
        if let Some((index, cpu)) = &self.0.cpu
            && *index < count
        {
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
    pub(crate) fn new(kind: Option<i32>, scope: SynthScope, device: &dyn VoiceEngine) -> Self {
        let (length, cpu) = match scope {
            SynthScope::Consort { rate, values } => (values.len(), Some((4, rate))),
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
            SynthScope::Operator(_) => (0, None),
            SynthScope::Twin(_) => (TWIN_SCOPE_VALUES, None),
        };
        let readback = InstrumentScope(Arc::new(ScopeState {
            kind,
            rendered: AtomicBool::new(false),
            operator: match scope {
                SynthScope::Operator(rate) => Some(Box::new(crate::operator::Readback::new(rate))),
                _ => None,
            },
            cpu: cpu.map(|(index, _)| (index, CpuReadback::default())),
            length,
            values: std::array::from_fn(|_| AtomicU32::new(0)),
            snapshot: match scope {
                SynthScope::Physical(_) => Some(SnapshotScope {
                    format: SnapshotFormat::Physical,
                    ..SnapshotScope::new(length, None)
                }),
                SynthScope::Mosaic => Some(SnapshotScope::new(length, Some(MOSAIC_PEAK))),
                SynthScope::Pendulum => Some(SnapshotScope::new(length, None)),
                _ => None,
            },
            wheels: device.wheels().map(|_| Default::default()),
            latched_peak: matches!(scope, SynthScope::Sampler(_)),
            lfos: (0..device.lfo_count())
                .map(|_| SnapshotScope::new(4, None))
                .collect(),
        }));
        scope.publish(&readback.0, device, 0.0, [0.0; 2]);
        readback.0.publish_lfos(|_, _| None);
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
            self.readback.0.rendered.store(true, Release);
        }
        self.readback
            .0
            .publish_lfos(|part, lfo| device.lfo_playback(part, lfo));
    }

    pub(crate) fn reset(&mut self, device: &dyn VoiceEngine) {
        if let (Some(timer), Some((_, cpu))) = (&mut self.timer, &self.readback.0.cpu) {
            timer.reset(cpu);
        }
        if let Some(scope) = device.synth_scope() {
            if let Some(snapshot) = &self.readback.0.snapshot {
                snapshot.peak.store(0, Relaxed);
            }
            if self.readback.0.latched_peak {
                self.readback.0.values[6].store(0, Relaxed);
            }
            scope.publish(&self.readback.0, device, 0.0, [0.0; 2]);
        }
        self.readback.0.publish_lfos(|_, _| None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reader_keeps_the_last_whole_block_while_the_next_one_is_unfinished() {
        let scope = super::SnapshotScope::new(3, Some(2));
        let read = || {
            let mut values = [0.; 3];
            (scope.read(&mut values, super::HeldPeak::Keep), values)
        };
        for block in 1..4 {
            let value = block as f32;
            scope.publish(&[value; 3], value);
            // The callback is held up after writing part of the next block.
            scope.fill(block + 1, &[-1.; 2]);
            assert_eq!(read(), (3, [value; 3]));
        }
    }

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
