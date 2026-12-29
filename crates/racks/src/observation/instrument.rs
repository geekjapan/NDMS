// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{
        AtomicI32, AtomicU8, AtomicU32,
        Ordering::{Relaxed, SeqCst},
        fence,
    },
};

use ndms_effects::{ActionSender, DeviceTelemetryPolicy};
use ndms_instruments::{
    GRAIN_SCOPE_VALUES, Instrument, InstrumentScope, LfoPlayback, LfoReadback, MosaicReadback,
    PitchWheel, TwinInput,
};
use ndms_midi::MidiEvent;

const MIDI_PITCHES: usize = 128;

pub(super) struct VoiceReadback {
    active: AtomicI32,
    revision: AtomicU32,
    held: [AtomicU8; MIDI_PITCHES],
    count: AtomicU8,
    sampler_position: AtomicU32,
    grain: Option<GrainScope>,
    synth_scope: Option<InstrumentScope>,
    mosaic: Option<MosaicReadback>,
    pitch_wheel: Option<PitchWheel>,
    actions: Option<ActionSender>,
    lfo: Option<LfoReadback>,
    twin: Option<Arc<TwinInput>>,
}

impl VoiceReadback {
    pub(super) fn new(mut instrument: Option<&mut Instrument>) -> Self {
        let actions = instrument
            .as_deref_mut()
            .and_then(Instrument::enable_actions);
        let synth_scope = instrument
            .as_deref_mut()
            .and_then(Instrument::observe_synth_scope);
        let pitch_wheel = instrument
            .as_deref_mut()
            .and_then(Instrument::enable_pitch_wheel);
        let instrument = instrument.as_deref();
        let lfo = instrument
            .filter(|_| synth_scope.as_ref().and_then(|s| s.sampler_lfo()).is_none())
            .and_then(LfoReadback::observe);
        Self {
            synth_scope,
            pitch_wheel,
            active: AtomicI32::new(
                instrument
                    .and_then(Instrument::active_voices)
                    .map_or(-1, |n| n as i32),
            ),
            revision: AtomicU32::new(0),
            held: std::array::from_fn(|_| AtomicU8::new(0)),
            count: AtomicU8::new(0),
            sampler_position: AtomicU32::new((-1.0_f32).to_bits()),
            grain: instrument
                .filter(|instrument| instrument.has_grain_scope())
                .map(|_| GrainScope::new()),
            mosaic: instrument.and_then(Instrument::mosaic_readback).cloned(),
            actions,
            lfo,
            twin: instrument.and_then(TwinInput::observe),
        }
    }

    pub(super) fn voice_count(&self) -> i32 {
        self.active.load(Relaxed)
    }

    pub(super) fn sampler_position(&self) -> f32 {
        f32::from_bits(self.sampler_position.load(Relaxed))
    }

    pub(super) fn sampler_lfo(&self) -> Option<ndms_instruments::LfoPlayback> {
        self.synth_scope.as_ref()?.sampler_lfo()
    }

    pub(super) fn lfo_playback(&self, part: usize, lfo: usize) -> Option<LfoPlayback> {
        self.lfo.as_ref()?.read(part, lfo)
    }

    pub(super) fn twin_input(&self) -> Option<&Arc<TwinInput>> {
        self.twin.as_ref()
    }

    pub(super) fn mosaic(&self) -> Option<&MosaicReadback> {
        self.mosaic.as_ref()
    }

    pub(super) fn action_sender(&self) -> Option<&ActionSender> {
        self.actions.as_ref()
    }

    pub(super) fn pitch_wheel(&self) -> Option<&PitchWheel> {
        self.pitch_wheel.as_ref()
    }

    pub(super) fn scope(&self, output: &mut [f32]) -> usize {
        if let Some(scope) = &self.synth_scope {
            scope.read(output)
        } else {
            self.grain.as_ref().map_or(0, |grain| grain.read(output))
        }
    }

    pub(super) fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        if let Some(scope) = &self.synth_scope {
            scope.bind_device_telemetry(policy);
        }
    }

    pub(super) fn held_notes(&self, output: &mut [u8]) -> usize {
        for _ in 0..3 {
            let before = self.revision.load(SeqCst);
            if before & 1 != 0 {
                continue;
            }
            let count = usize::from(self.count.load(Relaxed)).min(output.len());
            for (out, pitch) in output[..count].iter_mut().zip(&self.held) {
                *out = pitch.load(Relaxed);
            }
            fence(SeqCst);
            if self.revision.load(Relaxed) == before {
                return count;
            }
        }
        0
    }

    pub(super) fn update(&self, instrument: &Instrument, sampler: bool, events: &[MidiEvent]) {
        if let Some(input) = &self.twin {
            input.publish(events);
        }
        self.active
            .store(instrument.active_voices().map_or(-1, |n| n as i32), Relaxed);
        let mut pitches = [0; MIDI_PITCHES];
        let count = instrument.held_notes(&mut pitches).min(pitches.len());
        if count != 0 || self.count.load(Relaxed) != 0 {
            self.publish_pitches(&pitches[..count]);
        }
        if sampler {
            let position = instrument
                .sample_playheads()
                .map_or(-1.0, |positions| positions[0]);
            self.sampler_position.store(position.to_bits(), Relaxed);
        }
        if let Some(grain) = &self.grain {
            let mut output = [0.0; GRAIN_SCOPE_VALUES];
            let count = instrument.grain_scope(&mut output);
            grain.publish(&output[..count]);
        }
        if let Some(lfo) = &self.lfo {
            lfo.publish(|part, lfo| instrument.lfo_playback(part, lfo));
        }
    }

    pub(super) fn clear(&self) {
        self.sampler_position.store((-1.0_f32).to_bits(), Relaxed);
        if self.active.load(Relaxed) >= 0 {
            self.active.store(0, Relaxed);
        }
        if self.count.load(Relaxed) != 0 {
            self.publish_pitches(&[]);
        }
        if let Some(grain) = &self.grain {
            grain.publish(&[0.0; 2]);
        }
        if let Some(lfo) = &self.lfo {
            lfo.publish(|_, _| None);
        }
        if let Some(input) = &self.twin {
            input.interrupt();
        }
    }

    fn publish_pitches(&self, pitches: &[u8]) {
        self.revision.fetch_add(1, SeqCst);
        for (pitch, value) in self.held.iter().zip(pitches) {
            pitch.store(*value, Relaxed);
        }
        self.count.store(pitches.len() as u8, Relaxed);
        self.revision.fetch_add(1, SeqCst);
    }
}

struct GrainScope {
    revision: AtomicU32,
    count: AtomicU32,
    values: Box<[AtomicU32]>,
}

impl GrainScope {
    fn new() -> Self {
        Self {
            revision: AtomicU32::new(0),
            count: AtomicU32::new(2),
            values: (0..GRAIN_SCOPE_VALUES).map(|_| AtomicU32::new(0)).collect(),
        }
    }

    fn publish(&self, values: &[f32]) {
        self.revision.fetch_add(1, SeqCst);
        for (value, sample) in self.values.iter().zip(values) {
            value.store(sample.to_bits(), Relaxed);
        }
        self.count.store(values.len() as u32, Relaxed);
        self.revision.fetch_add(1, SeqCst);
    }

    fn read(&self, output: &mut [f32]) -> usize {
        if output.len() < 2 {
            return 0;
        }
        for _ in 0..3 {
            let before = self.revision.load(SeqCst);
            if before & 1 != 0 {
                continue;
            }
            let count = (self.count.load(Relaxed) as usize).min(output.len());
            if count < 2 {
                return 0;
            }
            let grains = (count - 2) / 3;
            let count = 2 + grains * 3;
            for (out, value) in output[..count].iter_mut().zip(&self.values) {
                *out = f32::from_bits(value.load(Relaxed));
            }
            fence(SeqCst);
            if self.revision.load(Relaxed) == before {
                output[1] = grains as f32;
                return count;
            }
        }
        0
    }
}
