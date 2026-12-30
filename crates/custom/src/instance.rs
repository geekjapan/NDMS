// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/devices/Custom{AudioEffect,Instrument}Dsp.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::format::{Image, Kind, MAX_PARAMETERS, MAX_SAMPLES, Role};
use crate::intrinsics::{self, SampleView};
use crate::midi::{Midi, PassedNotes, Timing};
use crate::verify::{self, MAX_BLOCK_COST, MAX_COST_PER_ENTRY};
use crate::vm::{self, Machine, Signal, VoiceMemory};
use crate::{Error, Frame, MAX_SAMPLE_SECONDS, Program, SavedState};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use std::sync::Arc;

pub(crate) const MAX_EVENTS_PER_BLOCK: usize = 2048;
/// Notes that one block of a MIDI effect may send (CustomMidiEffect.h:107).
pub const MAX_MIDI_NOTES_PER_BLOCK: usize = 1024;
const MAX_BORROWED_SAMPLE_BYTES: usize = 16 << 20;
const MAX_BORROWED_SAMPLE_SECONDS: usize = 30;
const MAX_BPM: f64 = 1000.0;
const CALL_BUDGET: usize = 2 * MAX_COST_PER_ENTRY;

// Nota reserves room for init and block, then twice the verified cost of the
// current render. Each fading instance computes its own budget.
fn render_budget(cost_per_sample: usize, frames: usize, voices: usize) -> usize {
    CALL_BUDGET + 2 * cost_per_sample.max(1) * frames * voices
}

#[derive(Clone, Copy, Debug)]
pub struct ProcessContext {
    pub start_frame: u64,
    pub beat: f64,
    pub bpm: f64,
    pub playing: bool,
}

impl Default for ProcessContext {
    fn default() -> Self {
        Self {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: false,
        }
    }
}

impl ProcessContext {
    pub(crate) fn globals(self, rate: f64, frames: usize) -> [f64; 5] {
        [
            rate,
            self.bpm,
            self.beat,
            f64::from(self.playing),
            frames as f64,
        ]
    }

    pub(crate) fn beat_step(self, rate: f64) -> f64 {
        if self.playing {
            self.bpm / (60.0 * rate)
        } else {
            0.0
        }
    }

    fn span(self, signal: &mut Signal<'_>, rate: f64, start: usize, frames: usize) {
        signal.frames = frames;
        let step = self.beat_step(rate);
        for (i, beat) in signal.beat[..frames].iter_mut().enumerate() {
            *beat = self.beat + (start + i) as f64 * step;
        }
        signal.globals[2] = signal.beat[0];
    }

    fn valid(self) -> bool {
        self.beat.is_finite() && self.bpm.is_finite() && self.bpm > 0.0 && self.bpm <= MAX_BPM
    }
}

#[derive(Clone, Copy, Default)]
struct Note {
    id: u64,
    pitch: u8,
    velocity: f32,
    release: bool,
    expression: [f64; 3],
    age: u64,
}

impl Note {
    fn matches(self, pitch: u8, id: u64) -> bool {
        self.pitch == pitch && (id == 0 || self.id == id)
    }

    fn fields(self) -> [f64; 8] {
        let pitch = f64::from(self.pitch);
        [
            pitch,
            440.0 * ((pitch + self.expression[0] - 69.0) / 12.0).exp2(),
            f64::from(self.velocity),
            f64::from(!self.release),
            self.expression[1],
            self.expression[2],
            0.0,
            0.0,
        ]
    }
}

struct Voice {
    note: Option<Note>,
    memory: VoiceMemory,
    quiet: usize,
}

struct Instrument {
    voices: Vec<Voice>,
    age: u64,
    channel: [f64; 3],
}

struct Sample {
    frames: usize,
    channels: usize,
    sample_rate: u32,
    fingerprint: [u8; 32],
    data: Arc<[f32]>,
}

impl Instrument {
    fn new(image: &Image) -> Self {
        Self {
            voices: (0..image.voices)
                .map(|_| Voice {
                    note: None,
                    memory: VoiceMemory::new(image),
                    quiet: 0,
                })
                .collect(),
            age: 0,
            channel: [0.0; 3],
        }
    }

    fn silence(&mut self) {
        self.channel = [0.0; 3];
        for voice in &mut self.voices {
            voice.note = None;
        }
    }

    fn pick(&self, pitch: u8) -> usize {
        self.voices
            .iter()
            .position(|voice| {
                voice
                    .note
                    .is_some_and(|note| note.pitch == pitch && !note.release)
            })
            .or_else(|| self.voices.iter().position(|voice| voice.note.is_none()))
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .filter_map(|(i, voice)| voice.note.map(|note| (i, note)))
                    .min_by_key(|(_, note)| (!note.release, note.age))
                    .map_or(0, |(i, _)| i)
            })
    }

    fn express(&mut self, target: Option<(u8, u64)>, dimension: usize, value: f64) {
        if target.is_none() {
            self.channel[dimension] = value;
        }
        for voice in &mut self.voices {
            if let Some(note) = &mut voice.note
                && target.is_none_or(|(pitch, id)| note.matches(pitch, id))
            {
                note.expression[dimension] = value;
            }
        }
    }

    fn event(
        &mut self,
        machine: &mut Machine,
        image: &Image,
        signal: &mut Signal<'_>,
        event: MidiEventKind,
    ) -> Result<(), Error> {
        match event {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if pitch <= 127 && velocity > 0.0 => {
                let index = self.pick(pitch);
                self.age = self.age.wrapping_add(1);
                let note = Note {
                    id: note_id,
                    pitch,
                    velocity: velocity.min(1.0),
                    expression: self.channel,
                    age: self.age,
                    release: false,
                };
                let voice = &mut self.voices[index];
                voice.memory.reset(image);
                voice.note = Some(note);
                voice.quiet = 0;
                if let Some(entry) = image.entry(Role::VoiceOn) {
                    signal.event = note.fields();
                    let mut budget = CALL_BUDGET;
                    vm::run(
                        machine,
                        image,
                        entry,
                        signal,
                        Some(&mut voice.memory),
                        &mut budget,
                    )?;
                }
            }
            MidiEventKind::NoteOff { note_id, pitch, .. }
            | MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } => {
                for voice in &mut self.voices {
                    if let Some(note) = &mut voice.note
                        && note.matches(pitch, note_id)
                        && !note.release
                    {
                        note.release = true;
                        if let Some(entry) = image.entry(Role::VoiceOff) {
                            signal.event = note.fields();
                            let mut budget = CALL_BUDGET;
                            vm::run(
                                machine,
                                image,
                                entry,
                                signal,
                                Some(&mut voice.memory),
                                &mut budget,
                            )?;
                        }
                    }
                }
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } if value.is_finite() => {
                let value = f64::from(value);
                let (dimension, value) = match dimension {
                    ExpressionDimension::Pitch => (0, value.clamp(-96.0, 96.0)),
                    ExpressionDimension::Pressure => (1, value.clamp(0.0, 1.0)),
                    ExpressionDimension::Timbre => (2, value.clamp(0.0, 1.0)),
                };
                self.express(Some((pitch, note_id)), dimension, value);
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.express(None, 0, f64::from(value) * 2.0),
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.express(None, 1, f64::from(value)),
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.express(None, 2, f64::from(value)),
            MidiEventKind::PitchBend { value } => {
                self.express(None, 0, f64::from(ndms_midi::normalized_wheel(value)) * 2.0);
            }
            MidiEventKind::PolyPressure { pitch, value } => {
                self.express(Some((pitch, 0)), 1, f64::from(value.min(127)) / 127.0);
            }
            MidiEventKind::ChannelPressure { value } => {
                self.express(None, 1, f64::from(value.min(127)) / 127.0);
            }
            MidiEventKind::ControlChange {
                controller: 74,
                value,
            } => {
                self.express(None, 2, f64::from(value.min(127)) / 127.0);
            }
            MidiEventKind::AllNotesOff => self.silence(),
            _ => {}
        }
        Ok(())
    }
}

pub struct Instance {
    program: Program,
    rate: f64,
    max_block: usize,
    machine: Machine,
    params: [f32; MAX_PARAMETERS],
    scratch: Vec<Frame>,
    approval_fade_remaining: usize,
    outgoing_frames: Option<usize>,
    initialised: bool,
    fault: bool,
    instrument: Option<Instrument>,
    midi: Option<Midi>,
    samples: [Option<Sample>; MAX_SAMPLES],
    wanted_samples: [[u8; 32]; MAX_SAMPLES],
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.outgoing_frames.is_some() {
            self.program.approval.release_tail();
        }
    }
}

impl Instance {
    pub(crate) fn new(program: Program, rate: f64, max_block: usize) -> Result<Self, Error> {
        if !(rate > 0.0
            && rate <= 768_000.0
            && (1..=4096).contains(&max_block)
            && (max_block as f64 * (MAX_BPM / (60.0 * rate))).is_finite())
        {
            return Err(Error::Limit("sample rate or block size"));
        }
        let image = &program.image;
        verify::memory(image, rate)?;
        if image.kind == Kind::Midi
            && image.entry(Role::Init).map_or(0, |entry| entry.cost)
                + (image.params.len() + image.buffers.len()) * max_block
                > MAX_BLOCK_COST
        {
            return Err(Error::Limit("aggregate processing cost per block"));
        }
        let machine = Machine::new(image, rate)?;
        let mut params = [0.0; MAX_PARAMETERS];
        for p in &image.params {
            params[usize::from(p.slot)] = p.normalized(p.default) as f32;
        }
        let instrument = (image.kind == Kind::Instrument).then(|| Instrument::new(image));
        let midi = (image.kind == Kind::Midi).then(Midi::new);
        Ok(Self {
            program,
            rate,
            max_block,
            machine,
            params,
            scratch: vec![[0.0; 2]; max_block],
            approval_fade_remaining: 0,
            outgoing_frames: None,
            initialised: false,
            fault: false,
            instrument,
            midi,
            samples: std::array::from_fn(|_| None),
            wanted_samples: [[0; 32]; MAX_SAMPLES],
        })
    }

    pub fn kind(&self) -> Kind {
        self.program.kind()
    }

    pub fn is_approved(&self) -> bool {
        self.program
            .approval
            .may_process(self.outgoing_frames.is_some())
    }

    /// Reserve the last 10 ms for a single outgoing renderer at the handoff boundary.
    pub fn begin_output_fade(&mut self) -> bool {
        if self.kind() == Kind::Midi || !self.program.approval.claim_tail() {
            return false;
        }
        self.outgoing_frames = Some(self.approval_fade_frames());
        true
    }

    pub fn has_same_approval(&self, other: &Self) -> bool {
        self.uses_approval(&other.program.approval)
    }

    pub fn uses_approval(&self, approval: &crate::Approval) -> bool {
        Arc::ptr_eq(&self.program.approval.state, &approval.state)
    }

    pub fn latency_frames(&self) -> u32 {
        self.program.latency_frames()
    }

    /// The release that a host plans for. A voice rings on until it falls silent, so a live
    /// host also waits while [`Self::active_voices`] is not zero.
    pub fn tail_frames(&self) -> u64 {
        match self.kind() {
            Kind::Instrument => (self.rate * 10.0).ceil() as u64,
            Kind::Audio => u64::from(self.program.latency_frames()) + self.rate.ceil() as u64,
            Kind::Midi => 0,
        }
    }

    /// Keep channel expression for future notes when the host replaces an instrument.
    pub fn continue_channel_expression_from(&mut self, previous: &Self) {
        if let (Some(next), Some(old)) = (&mut self.instrument, &previous.instrument) {
            next.channel = old.channel;
        }
    }

    pub fn active_voices(&self) -> usize {
        self.instrument.as_ref().map_or(0, |inst| {
            inst.voices
                .iter()
                .filter(|voice| voice.note.is_some())
                .count()
        })
    }

    /// A live host that missed its block deadline stops this instance until reset.
    pub fn stop_after_dropout(&mut self) {
        self.fault = true;
        self.approval_fade_remaining = 0;
        if let Some(instrument) = &mut self.instrument {
            instrument.silence();
        }
    }

    pub fn is_faulted(&self) -> bool {
        self.fault
    }

    pub fn taps(&self) -> &[f32] {
        self.machine.taps()
    }

    /// Visits recent tap writes since the previous cursor and returns the new cursor.
    pub fn visit_tap(&self, tap: usize, cursor: u64, emit: impl FnMut(f32)) -> u64 {
        self.machine.visit_tap(tap, cursor, emit)
    }

    pub fn parameters(&self) -> &[crate::Parameter] {
        self.program.parameters()
    }

    pub fn set_parameter(&mut self, slot: u8, normalized: f32) -> Result<(), Error> {
        self.preview_parameter(slot, Some(normalized))?;
        self.params[usize::from(slot)] = normalized.clamp(0., 1.);
        Ok(())
    }

    pub fn parameter_value(&self, slot: u8) -> f32 {
        self.params[usize::from(slot)]
    }

    /// Restore any non-driven parameter whose current value differs from `authored` (for
    /// instance after deleting an automation lane). Returns whether any parameter changed.
    pub fn restore_parameters_from(
        &mut self,
        authored: &Self,
        driven: impl Fn(u32) -> bool,
    ) -> bool {
        let mut changed = false;
        for parameter in self.program.parameters() {
            let slot = parameter.slot;
            let index = usize::from(slot);
            let next = authored.params[index];
            if self.params[index] != next && !driven(u32::from(slot)) {
                let display = parameter.display(f64::from(next));
                self.machine.targets[index] = display;
                self.params[index] = next;
                changed = true;
            }
        }
        changed
    }

    /// Override the DSP target without replacing the underlying automation value.
    /// Passing None restores the last value set by the project or playback.
    pub fn preview_parameter(&mut self, slot: u8, normalized: Option<f32>) -> Result<(), Error> {
        let p = self
            .parameters()
            .iter()
            .find(|p| p.slot == slot)
            .ok_or(Error::Format("unknown parameter slot"))?;
        let normalized = normalized.unwrap_or(self.params[usize::from(slot)]);
        if !normalized.is_finite() {
            return Err(Error::Format("non-finite parameter value"));
        }
        let normalized = normalized.clamp(0.0, 1.0);
        let display = p.display(f64::from(normalized));
        self.machine.targets[usize::from(slot)] = display;
        Ok(())
    }

    pub fn saved_state(&self) -> SavedState {
        let values = self
            .parameters()
            .iter()
            .map(|p| (p.id, self.params[usize::from(p.slot)]))
            .collect();
        SavedState::new(
            *self.program.source_fingerprint(),
            values,
            self.instrument.is_some().then_some(self.wanted_samples),
        )
    }

    pub fn restore_state(&mut self, state: &SavedState) -> Result<(), Error> {
        if state.source_fingerprint() != self.program.source_fingerprint() {
            return Err(Error::DifferentSource);
        }
        if state.sample_fingerprints().is_some() && self.kind() != Kind::Instrument {
            return Err(Error::WrongKind);
        }
        if self.kind() == Kind::Instrument {
            self.wanted_samples = state.sample_fingerprints().copied().unwrap_or_default();
            for (sample, wanted) in self.samples.iter_mut().zip(self.wanted_samples) {
                if sample
                    .as_ref()
                    .is_some_and(|sample| sample.fingerprint != wanted)
                {
                    *sample = None;
                }
            }
        }
        for &(id, value) in state.values() {
            if let Some(param) = self.parameters().iter().find(|p| p.id == id) {
                self.set_parameter(param.slot, value)?;
            }
        }
        Ok(())
    }

    /// Supplies already-decoded interleaved PCM. The VM has no asset lookup or file access.
    pub fn set_sample(
        &mut self,
        slot: usize,
        rate: u32,
        channels: usize,
        data: &[f32],
    ) -> Result<(), Error> {
        self.set_verified_sample(slot, rate, channels, data, [0; 32])
    }

    /// Supplies PCM previously decoded and verified against the named WAV asset by the host.
    pub fn set_verified_sample(
        &mut self,
        slot: usize,
        rate: u32,
        channels: usize,
        data: &[f32],
        fingerprint: [u8; 32],
    ) -> Result<(), Error> {
        self.install_sample(slot, rate, channels, data, fingerprint, false)
    }

    /// Adopts the host's immutable interleaved PCM for the fingerprint in a restored slot.
    /// The host verifies the fingerprint against the WAV bytes before supplying the PCM.
    pub fn set_verified_sample_arc(
        &mut self,
        slot: usize,
        rate: u32,
        channels: usize,
        data: Arc<[f32]>,
        fingerprint: [u8; 32],
    ) -> Result<(), Error> {
        self.install_sample(slot, rate, channels, data, fingerprint, true)
    }

    fn install_sample(
        &mut self,
        slot: usize,
        rate: u32,
        channels: usize,
        data: impl AsRef<[f32]> + Into<Arc<[f32]>>,
        fingerprint: [u8; 32],
        shared: bool,
    ) -> Result<(), Error> {
        if self.instrument.is_none() {
            return Err(Error::WrongKind);
        }
        let pcm = data.as_ref();
        if slot >= MAX_SAMPLES
            || !(8000..=384_000).contains(&rate)
            || !(1..=2).contains(&channels)
            || !pcm.len().is_multiple_of(channels)
        {
            return Err(Error::Format("sample layout"));
        }
        let expected = self.wanted_samples[slot];
        if (shared || expected != [0; 32]) && expected != fingerprint {
            return Err(Error::Format(
                "sample fingerprint does not match saved slot",
            ));
        }
        if shared && (fingerprint == [0; 32] || pcm.is_empty()) {
            return Err(Error::Format("missing verified sample"));
        }
        if pcm.is_empty() {
            self.samples[slot] = None;
            self.wanted_samples[slot] = fingerprint;
            return Ok(());
        }
        let max_seconds = if shared {
            MAX_SAMPLE_SECONDS
        } else {
            MAX_BORROWED_SAMPLE_SECONDS
        };
        let frames = pcm.len() / channels;
        if frames > rate as usize * max_seconds {
            return Err(Error::Limit("sample duration"));
        }
        if !shared && size_of_val(pcm) > MAX_BORROWED_SAMPLE_BYTES {
            return Err(Error::Limit("sample byte limit"));
        }
        if pcm.iter().any(|sample| !sample.is_finite()) {
            return Err(Error::Format("non-finite sample"));
        }
        self.samples[slot] = Some(Sample {
            frames,
            channels,
            sample_rate: rate,
            fingerprint,
            data: data.into(),
        });
        self.wanted_samples[slot] = fingerprint;
        Ok(())
    }

    fn approval_fade_frames(&self) -> usize {
        ((self.rate * 0.010) as usize).max(1)
    }

    /// Fade a newly installed audio program in from its dry input.
    pub fn fade_in_after_approval(&mut self) {
        self.approval_fade_remaining = self.approval_fade_frames();
    }

    pub fn reset(&mut self) {
        self.approval_fade_remaining = 0;
        self.initialised = false;
        self.fault = false;
        self.machine.reset(&self.program.image);
        self.machine.snap_smoothing();
        if let Some(inst) = &mut self.instrument {
            inst.silence();
        }
        if let Some(midi) = &mut self.midi {
            midi.request_reset();
        }
    }

    fn check(&mut self, kind: Kind, frames: usize, context: ProcessContext) -> Result<(), Error> {
        if self.kind() != kind {
            return Err(Error::WrongKind);
        }
        if frames > self.max_block {
            return Err(Error::Limit("processing block length"));
        }
        if !context.valid() {
            return Err(Error::Format("invalid transport context"));
        }
        if !self
            .program
            .approval
            .may_process(self.outgoing_frames.is_some())
        {
            return Err(Error::Unapproved);
        }
        if let Some(left) = &mut self.outgoing_frames {
            if *left == 0 || frames == 0 {
                return Err(Error::Unapproved);
            }
            *left = left.checked_sub(frames).ok_or(Error::Unapproved)?;
        }
        if self.fault {
            return Err(Error::Fault("instance stopped after a fault"));
        }
        Ok(())
    }

    fn start(
        initialised: &mut bool,
        machine: &mut Machine,
        image: &Image,
        signal: &mut Signal<'_>,
        budget: &mut usize,
    ) -> Result<(), Error> {
        if !*initialised {
            if let Some(init) = image.entry(Role::Init) {
                vm::run(machine, image, init, signal, None, budget)?;
            }
            *initialised = true;
        }
        if let Some(block) = image.entry(Role::Block) {
            vm::run(machine, image, block, signal, None, budget)?;
        }
        Ok(())
    }

    pub fn process_audio(
        &mut self,
        frames: &mut [Frame],
        sidechain: Option<&[Frame]>,
        context: ProcessContext,
    ) -> Result<(), Error> {
        self.check(Kind::Audio, frames.len(), context)?;
        if sidechain.is_some_and(|input| input.len() != frames.len()) {
            return Err(Error::Format("sidechain block length"));
        }
        if let Err(error) = self.audio(frames, sidechain, context) {
            self.approval_fade_remaining = 0;
            self.fault = true;
            return Err(error);
        }
        if !self
            .program
            .approval
            .may_process(self.outgoing_frames.is_some())
        {
            return Err(Error::Unapproved);
        }
        let wet = &self.scratch[..frames.len()];
        let fade = frames.len().min(self.approval_fade_remaining);
        if fade != 0 {
            let length = self.approval_fade_frames();
            for (dry, wet) in frames[..fade].iter_mut().zip(wet) {
                let gain = (length - self.approval_fade_remaining) as f64 / length as f64;
                for (dry, wet) in dry.iter_mut().zip(wet) {
                    *dry = (f64::from(*dry) * (1.0 - gain) + f64::from(*wet) * gain) as f32;
                }
                self.approval_fade_remaining -= 1;
            }
        }
        frames[fade..].copy_from_slice(&wet[fade..]);
        Ok(())
    }

    fn audio(
        &mut self,
        frames: &[Frame],
        sidechain: Option<&[Frame]>,
        context: ProcessContext,
    ) -> Result<(), Error> {
        let image = &self.program.image;
        let entry = image.entry(Role::Process).ok_or(Error::WrongKind)?;
        let mut budget = render_budget(entry.cost, frames.len(), 1);
        let mut signal = Signal {
            globals: context.globals(self.rate, frames.len()),
            ..Default::default()
        };
        Self::start(
            &mut self.initialised,
            &mut self.machine,
            image,
            &mut signal,
            &mut budget,
        )?;
        let width = self.machine.width();
        for (chunk, inputs) in frames.chunks(width).enumerate() {
            if !self
                .program
                .approval
                .may_process(self.outgoing_frames.is_some())
            {
                return Err(Error::Unapproved);
            }
            let start = chunk * width;
            context.span(&mut signal, self.rate, start, inputs.len());
            for (i, input) in inputs.iter().enumerate() {
                let [l, r] = input.map(f64::from);
                let [key_l, key_r] = sidechain
                    .map_or([0.0; 2], |input| input[start + i])
                    .map(f64::from);
                signal.input[i] = [l, r, key_l, key_r];
                signal.output[i] = [l, r];
            }
            self.machine.smooth(image, inputs.len());
            vm::run(
                &mut self.machine,
                image,
                entry,
                &mut signal,
                None,
                &mut budget,
            )?;
            for (i, output) in signal.output[..inputs.len()].iter().enumerate() {
                self.scratch[start + i] = valid_output(*output)?;
            }
            self.machine.advance_buffers(inputs.len());
        }
        Ok(())
    }

    pub fn process_instrument(
        &mut self,
        output: &mut [Frame],
        events: &[MidiEvent],
        context: ProcessContext,
    ) -> Result<(), Error> {
        output.fill([0.0; 2]);
        if let Err(error) = self.check(Kind::Instrument, output.len(), context) {
            if let Some(inst) = &mut self.instrument {
                inst.silence();
            }
            return Err(error);
        }
        validate_events(events, output.len())?;
        let result = self
            .instrument(output.len(), events, context)
            .and_then(|()| {
                if self.is_approved() {
                    Ok(())
                } else {
                    Err(Error::Unapproved)
                }
            });
        if result.is_ok() {
            output.copy_from_slice(&self.scratch[..output.len()]);
        } else {
            self.fault = result != Err(Error::Unapproved);
            if let Some(inst) = &mut self.instrument {
                inst.silence();
            }
        }
        result
    }

    fn instrument(
        &mut self,
        frames: usize,
        events: &[MidiEvent],
        context: ProcessContext,
    ) -> Result<(), Error> {
        let image = &self.program.image;
        let entry = image.entry(Role::VoiceProcess).ok_or(Error::WrongKind)?;
        let inst = self.instrument.as_mut().ok_or(Error::WrongKind)?;
        let mut budget = render_budget(entry.cost, frames, image.voices);
        let sample_views = views(&self.samples);
        let mut signal = Signal {
            globals: context.globals(self.rate, frames),
            samples: &sample_views,
            ..Default::default()
        };
        Self::start(
            &mut self.initialised,
            &mut self.machine,
            image,
            &mut signal,
            &mut budget,
        )?;
        let quiet_frames = (self.rate / 20.0).max(1.0) as usize;
        let mut events = instrument_events(events).peekable();
        let mut index = 0;
        while index < frames {
            if !self
                .program
                .approval
                .may_process(self.outgoing_frames.is_some())
            {
                return Err(Error::Unapproved);
            }
            signal.globals[2] = context.beat + index as f64 * context.beat_step(self.rate);
            while events
                .peek()
                .is_some_and(|event| event.frame_offset as usize == index)
            {
                let event = events.next().ok_or(Error::Fault("event iteration"))?;
                inst.event(&mut self.machine, image, &mut signal, event.kind)?;
            }
            let end = events
                .peek()
                .map_or(frames, |e| e.frame_offset as usize)
                .min(index + self.machine.width());
            let count = end - index;
            context.span(&mut signal, self.rate, index, count);
            self.machine.smooth(image, count);
            let mut sums = [[0.0; 2]; vm::CHUNK];
            for voice in &mut inst.voices {
                let Some(note) = voice.note else { continue };
                signal.event = note.fields();
                signal.output[..count].fill([0.0; 2]);
                vm::run(
                    &mut self.machine,
                    image,
                    entry,
                    &mut signal,
                    Some(&mut voice.memory),
                    &mut budget,
                )?;
                for (sum, &output) in sums[..count].iter_mut().zip(&signal.output) {
                    let samples = valid_output(output)?;
                    for (target, sample) in sum.iter_mut().zip(output) {
                        *target += sample;
                    }
                    if note.release {
                        let quiet = samples[0].abs().max(samples[1].abs()) < 1e-5;
                        voice.quiet = if quiet { voice.quiet + 1 } else { 0 };
                        if voice.quiet >= quiet_frames {
                            voice.note = None;
                            break;
                        }
                    }
                }
            }
            for (output, &sum) in self.scratch[index..end].iter_mut().zip(&sums) {
                *output = valid_output(sum)?;
            }
            self.machine.advance_buffers(count);
            index = end;
        }
        Ok(())
    }

    /// Emits releases when processing shuts down. Subsequent blocks pass valid input
    /// through while the returned error describes the inactive program.
    pub fn process_midi(
        &mut self,
        frames: usize,
        input: &[MidiEvent],
        context: ProcessContext,
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), Error> {
        self.process_midi_with_track_panic(frames, input, context, false, emit)
    }

    /// Enable track-wide AllNotesOff for an instrument that silences every channel.
    pub fn process_midi_with_track_panic(
        &mut self,
        frames: usize,
        input: &[MidiEvent],
        context: ProcessContext,
        track_panic: bool,
        emit: impl FnMut(MidiEvent),
    ) -> Result<(), Error> {
        let limits = (MAX_MIDI_NOTES_PER_BLOCK, track_panic);
        self.process_midi_limited(frames, input, context, limits, emit)
    }

    /// Send at most `note_limit` notes. A note over it is dropped alone.
    pub fn process_midi_limited(
        &mut self,
        frames: usize,
        input: &[MidiEvent],
        context: ProcessContext,
        (note_limit, track_panic): (usize, bool),
        mut emit: impl FnMut(MidiEvent),
    ) -> Result<(), Error> {
        if let Err(error) = self.check(Kind::Midi, frames, context) {
            if let Some(midi) = &mut self.midi {
                if matches!(error, Error::Unapproved | Error::Fault(_))
                    && validate_events(input, frames).is_ok()
                {
                    midi.pass_through(context.start_frame, frames, input, track_panic, &mut emit);
                } else {
                    midi.release(&mut emit);
                }
            }
            return Err(error);
        }
        if let Err(error) = validate_events(input, frames) {
            if let Some(midi) = &mut self.midi {
                midi.release(&mut emit);
            }
            return Err(error);
        }
        let midi = self.midi.as_mut().ok_or(Error::WrongKind)?;
        let image = &self.program.image;
        let result = midi.process(
            &mut self.machine,
            image,
            &mut self.initialised,
            Timing {
                globals: context.globals(self.rate, frames),
                step: context.beat_step(self.rate),
                start: context.start_frame,
                note_limit,
                track_panic,
            },
            input,
            &mut emit,
        );
        if result.is_err() {
            midi.release(&mut emit);
            self.fault = true;
        }
        result
    }

    /// Keep queued and sounding notes when the song loops back to `start`.
    pub fn continue_midi_at(&mut self, start: u64) {
        if let Some(midi) = &mut self.midi {
            midi.continue_at(start);
        }
    }

    /// Take the place of a playing MIDI effect. Only the notes that it left sounding end.
    pub fn end_midi_notes_of(&mut self, old: &mut Self) {
        if let (Some(midi), Some(old)) = (&mut self.midi, &mut old.midi) {
            midi.end_first(old.sounding());
        }
    }

    /// Start where notes passed without a program. Only those that still sound end.
    pub fn end_passed_midi_notes(&mut self, passed: &mut PassedNotes) {
        if let Some(midi) = &mut self.midi {
            midi.end_first(passed.notes());
        }
    }

    pub fn stop_midi(&mut self, emit: impl FnMut(MidiEvent)) -> Result<(), Error> {
        self.midi.as_mut().ok_or(Error::WrongKind)?.release(emit);
        Ok(())
    }
}

fn views(slots: &[Option<Sample>; MAX_SAMPLES]) -> [SampleView<'_>; intrinsics::MAX_SAMPLE_SLOTS] {
    std::array::from_fn(|i| {
        slots[i].as_ref().map_or(
            SampleView {
                data: &[],
                frames: 0,
                channels: 0,
                sample_rate: 48_000.0,
            },
            |sample| SampleView {
                data: &sample.data,
                frames: sample.frames,
                channels: sample.channels,
                sample_rate: f64::from(sample.sample_rate),
            },
        )
    })
}

// Like Nota's playEvents, deliver the opening expression to the new voice. A
// track panic separates presses even when they share a sample offset.
fn instrument_events(events: &[MidiEvent]) -> impl Iterator<Item = &MidiEvent> {
    let per_note = |event: &&MidiEvent| {
        matches!(
            event.kind,
            MidiEventKind::PolyPressure { .. } | MidiEventKind::Expression { .. }
        )
    };
    events
        .chunk_by(|a, b| a.frame_offset == b.frame_offset && b.kind != MidiEventKind::AllNotesOff)
        .flat_map(move |group| {
            group
                .iter()
                .filter(move |event| !per_note(event))
                .chain(group.iter().filter(per_note))
        })
}

fn validate_events(input: &[MidiEvent], frames: usize) -> Result<(), Error> {
    if input.len() > MAX_EVENTS_PER_BLOCK {
        return Err(Error::Limit("events per block"));
    }
    if input
        .last()
        .is_some_and(|note| note.frame_offset as usize >= frames)
        || input
            .windows(2)
            .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
        || input.iter().any(|event| event.channel > 15)
    {
        return Err(Error::Format("event order, offset or channel"));
    }
    Ok(())
}

fn valid_output(frame: [f64; 2]) -> Result<Frame, Error> {
    let result = frame.map(|x| x as f32);
    if result.iter().any(|sample| !sample.is_finite()) {
        Err(Error::Fault("non-finite DSP output"))
    } else {
        Ok(result)
    }
}
