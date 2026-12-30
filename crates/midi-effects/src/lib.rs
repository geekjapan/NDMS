// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MIDI effect processing derived from Nota ea4778c2.

mod arp;
mod chord;
mod length;
mod observation;
mod random;
mod scale;
mod settings;
mod velocity;

pub use arp::StepCc;
pub use observation::{DeviceWrites, MidiEffectObserver};
pub use random::dice_histogram;
pub use scale::{SCALE_MASKS, followed_scale};
pub use settings::{MidiEffectKind, Parameter};

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_transport::TempoMap;
use serde_json::Value;
use settings::Settings;

pub const MAX_BLOCK_NOTES: usize = 1024;
pub const MIDI_SCOPE_CAPACITY: usize = random::SCOPE_CAPACITY;

/// Resolves project parameters with the playback defaults and legacy migrations.
pub fn parameter_values(value: &Value) -> Result<Vec<f32>, MidiEffectError> {
    Ok(Settings::manifest(value)?.params)
}

#[derive(Debug, thiserror::Error)]
pub enum MidiEffectError {
    #[error("invalid MIDI effect field: {0}")]
    Field(&'static str),
    #[error("unsupported MIDI effect kind: {0}")]
    Kind(u64),
    #[error("unsupported MIDI effect state: {0}")]
    Unsupported(&'static str),
}

#[derive(Clone, Copy)]
struct Note {
    offset: u32,
    track: usize,
    role: u16,
    channel: u8,
    id: u64,
    pitch: u8,
    velocity: f32,
    duration: f32,
    on: bool,
    replayed: bool,
    releases_replayed_voice: bool,
}

impl Note {
    fn input(
        event: MidiEvent,
        duration: &impl Fn(u64) -> Option<f64>,
        origin: u32,
        replayed: bool,
    ) -> Option<Self> {
        let (on, id, pitch, velocity) = match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => (true, note_id, pitch, velocity),
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            } => (
                false,
                note_id,
                pitch,
                ndms_midi::normalized_velocity(velocity),
            ),
            _ => return None,
        };
        (pitch < 128 && (0.0..=1.0).contains(&velocity)).then(|| Self {
            offset: event.frame_offset - origin,
            track: event.track,
            role: event.role,
            channel: event.channel,
            id,
            pitch,
            velocity,
            duration: if on {
                duration(id)
                    .map(|beats| beats as f32)
                    .filter(|beats| beats.is_finite() && *beats > 0.0)
                    .unwrap_or(0.0)
            } else {
                0.0
            },
            on,
            replayed,
            releases_replayed_voice: false,
        })
    }

    fn event(self, origin: u32) -> MidiEvent {
        let velocity = self.velocity.clamp(0.0, 1.0);
        let kind = if self.on {
            MidiEventKind::NoteOn {
                note_id: self.id,
                pitch: self.pitch,
                velocity,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: self.id,
                pitch: self.pitch,
                velocity: ndms_midi::velocity_byte(velocity),
            }
        };
        MidiEvent {
            frame_offset: self.offset + origin,
            track: self.track,
            role: self.role,
            channel: self.channel,
            kind,
        }
    }

    fn is_on(self) -> bool {
        self.on
    }

    fn off(self, offset: u32, velocity: f32) -> Self {
        Self {
            offset,
            velocity,
            duration: 0.0,
            on: false,
            ..self
        }
    }

    fn destination(self, other: Self) -> bool {
        self.track == other.track && self.role == other.role && self.channel == other.channel
    }

    fn key(self, other: Self) -> bool {
        self.pitch == other.pitch && self.destination(other)
    }
}

struct Output<'a> {
    notes: &'a mut Vec<Note>,
    limit: usize,
    overflowed: &'a mut bool,
}

impl Output<'_> {
    fn push(&mut self, note: Note) -> bool {
        if self.notes.len() >= self.limit {
            *self.overflowed = true;
            return false;
        }
        self.notes.push(note);
        true
    }
}

/// One call that Nota makes into a MIDI effect. The song clock is a straight line through it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiCall {
    pub start: u64,
    pub end: u64,
    /// Song position of `start`.
    pub beat: f64,
    pub samples_per_beat: f64,
}

impl MidiCall {
    fn beat_at(self, frame: u64) -> f64 {
        self.beat + (frame as f64 - self.start as f64) / self.samples_per_beat
    }

    /// Nota rounds both ends on the song's sample axis (Arpeggiator.h 193).
    fn sample(self, beat: f64) -> i64 {
        let nearest = |beat: f64| (beat * self.samples_per_beat + 0.5).floor() as i64;
        nearest(beat) - nearest(self.beat) + self.start as i64
    }

    /// Nota rounds the distance from the start of the call and keeps a release that is due
    /// inside the call off the next one (MidiNoteLength.h 134-139).
    fn release_sample(self, beat: f64) -> i64 {
        let distance = ((beat - self.beat) * self.samples_per_beat + 0.5).floor() as i64;
        let sample = self.start as i64 + distance;
        let end = self.end as i64;
        if beat < self.beat_at(self.end) {
            sample.min(end - 1)
        } else {
            sample.max(end)
        }
    }
}

#[derive(Clone, Copy)]
struct Block<'a> {
    tempo: &'a TempoMap,
    call: Option<MidiCall>,
    frame: u64,
    clock: u64,
    frames: u32,
    beat: f64,
    spb: f64,
    sample_rate: f64,
    /// Without a tempo lane, beats are samples over `spb` (Transport.h:90-91). The devices
    /// compare those beats before they round, so an edge on a block boundary depends on it.
    fixed: bool,
}

impl Block<'_> {
    fn end(self) -> u64 {
        self.clock.saturating_add(u64::from(self.frames))
    }

    fn beat_at(self, offset: u32) -> f64 {
        let frame = self.frame.saturating_add(u64::from(offset));
        if let Some(call) = self.call {
            call.beat_at(frame)
        } else if self.fixed {
            self.beat + f64::from(offset) / self.spb
        } else {
            self.tempo.frame_to_beat(frame, self.sample_rate)
        }
    }

    fn sample(self, beat: f64) -> i64 {
        if let Some(call) = self.call {
            return call.sample(beat);
        }
        let sample = if self.fixed {
            beat * self.spb
        } else {
            self.tempo.sample_at(beat, self.sample_rate)
        };
        (sample + 0.5).floor() as i64
    }

    /// `sample` of the beat at `offset`, without its rounding.
    fn sample_at(self, offset: u32) -> i64 {
        if self.call.is_some() {
            self.frame.saturating_add(u64::from(offset)) as i64
        } else {
            self.sample(self.beat_at(offset))
        }
    }

    /// The beat one sample after `beat`.
    fn next_sample(self, beat: f64) -> f64 {
        self.call.map_or_else(
            || {
                self.tempo
                    .beat_at_sample(self.sample(beat) as f64 + 1., self.sample_rate)
            },
            |call| beat + 1. / call.samples_per_beat,
        )
    }

    fn offset(self, beat: f64) -> u32 {
        let offset = if let Some(call) = self.call {
            call.release_sample(beat).saturating_sub(self.frame as i64)
        } else if self.fixed {
            ((beat - self.beat) * self.spb + 0.5).floor() as i64
        } else {
            self.sample(beat).saturating_sub(self.frame as i64)
        };
        offset.clamp(0, i64::from(self.frames - 1)) as u32
    }

    fn spb_at(self, beat: f64) -> f64 {
        self.call.map_or_else(
            || self.sample_rate * 60. / self.tempo.clock_bpm(beat),
            |call| call.samples_per_beat,
        )
    }

    fn frame_offset(self, frame: u64) -> u32 {
        frame
            .saturating_sub(self.clock)
            .min(u64::from(self.frames - 1)) as u32
    }
}

enum Effect {
    Arp(Box<arp::Arp>),
    Chord(chord::Chord),
    Scale(scale::Scale),
    Length(length::Length),
    Velocity(velocity::Velocity),
    Random(random::Random),
}

impl Effect {
    fn new(kind: MidiEffectKind) -> Self {
        match kind {
            MidiEffectKind::Arpeggiator => Self::Arp(Box::default()),
            MidiEffectKind::Chord => Self::Chord(chord::Chord::default()),
            MidiEffectKind::Scale => Self::Scale(scale::Scale::default()),
            MidiEffectKind::NoteLength => Self::Length(length::Length::default()),
            MidiEffectKind::Velocity => Self::Velocity(velocity::Velocity::default()),
            MidiEffectKind::Random => Self::Random(random::Random::default()),
        }
    }

    fn process(
        &mut self,
        settings: &mut Settings,
        block: Block,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        match self {
            Self::Arp(fx) => fx.process(settings, block, input, out),
            Self::Chord(fx) => fx.process(settings, block, input, out),
            Self::Scale(fx) => fx.process(settings, block.frames as usize, input, out),
            Self::Length(fx) => fx.process(settings, block, input, out),
            Self::Velocity(fx) => fx.process(settings, input, out),
            Self::Random(fx) => fx.process(settings, block, input, out),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Arp(fx) => fx.reset(),
            Self::Chord(fx) => fx.reset(),
            Self::Scale(fx) => fx.reset(),
            Self::Length(fx) => fx.reset(),
            Self::Random(fx) => fx.reset(),
            Self::Velocity(_) => {}
        }
    }

    fn time_jump(&mut self, delta_beats: f64) {
        match self {
            Self::Arp(fx) => fx.time_jump(delta_beats),
            Self::Length(fx) => fx.time_jump(delta_beats),
            _ => {}
        }
    }
}

struct Device {
    settings: Settings,
    /// Controls an editor holds and the values playback last gave them.
    held: Vec<(usize, f32)>,
    effect: Effect,
    call: Option<MidiCall>,
    observer: Option<MidiEffectObserver>,
    restart_pending: bool,
}

impl Device {
    fn new(settings: Settings) -> Self {
        Self {
            effect: Effect::new(settings.kind),
            held: Vec::with_capacity(settings.params.len()),
            settings,
            call: None,
            observer: None,
            restart_pending: false,
        }
    }

    fn play_parameter(&mut self, index: usize, value: f32) -> bool {
        let Some(held) = self.held.iter_mut().find(|held| held.0 == index) else {
            return self.settings.set_parameter(index, value);
        };
        // Check the value against the setting's own limits, then put the held one back.
        let heard = self.settings.params[index];
        let accepted = self.settings.set_parameter(index, value);
        if accepted {
            held.1 = std::mem::replace(&mut self.settings.params[index], heard);
        }
        accepted
    }

    fn touch_parameter(&mut self, index: usize, value: Option<f32>) {
        let held = self.held.iter().position(|held| held.0 == index);
        match (value, held) {
            (Some(value), held) => {
                let Some(&playing) = self.settings.params.get(index) else {
                    return;
                };
                if self.settings.set_parameter(index, value) && held.is_none() {
                    self.held.push((index, playing));
                }
            }
            (None, Some(held)) => {
                self.settings.params[index] = self.held.swap_remove(held).1;
            }
            (None, None) => {}
        }
    }

    /// Take over what Learn and Follow Key wrote. The project that this device was prepared
    /// from may not have the last values, and a reset keeps them too.
    fn take_writes(&mut self, previous: &mut Self) {
        if let (Effect::Scale(next), Effect::Scale(old)) = (&mut self.effect, &mut previous.effect)
            && let Some(observer) = &previous.observer
        {
            let kept = observer.kept();
            std::mem::swap(&mut next.writes, &mut old.writes);
            for index in next.writes.after(kept) {
                self.settings.params[index] = previous.settings.params[index];
            }
            if let Some(observer) = &self.observer {
                observer.keep(kept);
            }
        }
    }

    fn publish(&mut self) {
        let Some(observer) = &self.observer else {
            return;
        };
        match &mut self.effect {
            Effect::Arp(effect) => effect.observe(observer),
            Effect::Chord(effect) => effect.observe(observer),
            Effect::Scale(effect) => effect.observe(&self.settings, observer),
            Effect::Length(effect) => effect.observe(observer),
            Effect::Velocity(effect) => effect.observe(observer),
            Effect::Random(effect) => effect.observe(observer),
        }
    }

    fn process(
        &mut self,
        mut block: Block,
        input: impl Iterator<Item = Note>,
        out: &mut Output<'_>,
    ) {
        if let Some(call) = self.call {
            block.beat = call.beat_at(block.frame);
            block.spb = call.samples_per_beat;
            block.call = Some(call);
        }
        if let Effect::Arp(arp) = &mut self.effect
            && !self.settings.bypassed
            && (std::mem::take(&mut self.restart_pending)
                | self
                    .observer
                    .as_ref()
                    .is_some_and(MidiEffectObserver::take_restart))
        {
            arp.restart(block.beat);
        }
        self.effect.process(&mut self.settings, block, input, out);
        self.publish();
    }
}

struct HeldAtBoundary {
    notes: Vec<Note>,
    overflow: bool,
}

impl HeldAtBoundary {
    fn new() -> Self {
        Self {
            notes: Vec::with_capacity(128),
            overflow: false,
        }
    }

    fn update(&mut self, incoming: impl Iterator<Item = Note>) {
        for note in incoming {
            let previous = self
                .notes
                .iter()
                .position(|held| held.id == note.id && held.key(note));
            if note.on && note.velocity > 0.0 {
                if let Some(index) = previous {
                    self.notes[index] = note;
                } else if self.notes.len() < self.notes.capacity() {
                    self.notes.push(note);
                } else {
                    self.overflow = true;
                }
            } else if let Some(index) = previous {
                self.notes.swap_remove(index);
            }
        }
    }

    fn single_notes_by_pitch(&self) -> Option<[Option<MidiEvent>; 128]> {
        if self.overflow {
            return None;
        }
        let mut pitches = [None; 128];
        for &note in &self.notes {
            if pitches[usize::from(note.pitch)]
                .replace(note.event(0))
                .is_some()
            {
                return None;
            }
        }
        Some(pitches)
    }
}

/// Bound on the last release and the longest note reaching the next effect.
#[derive(Clone, Copy)]
pub struct MidiTail {
    pub frames: u64,
    pub note_beats: f64,
}

impl MidiTail {
    pub fn new(note_beats: f64) -> Self {
        Self {
            frames: 0,
            note_beats,
        }
    }
}

/// A prepared MIDI effects chain for one track. Input uses block-relative offsets
/// and is ordered by frame, with all-notes-off events first at a shared frame.
pub struct MidiChain {
    devices: Vec<Device>,
    a: Vec<Note>,
    b: Vec<Note>,
    order: Vec<usize>,
    clock: u64,
    tempo: TempoMap,
    sample_rate: f64,
    overflowed: bool,
    held: Option<Vec<HeldAtBoundary>>,
}

impl MidiChain {
    pub fn prepare(
        track: &Value,
        sample_rate: impl Into<f64>,
        tempo: &TempoMap,
    ) -> Result<Self, MidiEffectError> {
        if !track.is_object() {
            return Err(MidiEffectError::Field("track"));
        }
        let mut devices = Vec::new();
        if let Some(effects) = track.get("midiEffects") {
            for effect in effects
                .as_array()
                .ok_or(MidiEffectError::Field("midiEffects"))?
            {
                devices.push(Device::new(Settings::manifest(effect)?));
            }
        }
        Self::new(devices, sample_rate, tempo)
    }

    pub fn prepare_preset(
        preset: &Value,
        sample_rate: impl Into<f64>,
        tempo: &TempoMap,
    ) -> Result<Self, MidiEffectError> {
        Self::new(
            vec![Device::new(Settings::preset(preset)?)],
            sample_rate,
            tempo,
        )
    }

    fn new(
        devices: Vec<Device>,
        sample_rate: impl Into<f64>,
        tempo: &TempoMap,
    ) -> Result<Self, MidiEffectError> {
        let sample_rate = sample_rate.into();
        if !(0.5..=f64::from(u32::MAX)).contains(&sample_rate) {
            return Err(MidiEffectError::Field("sample rate"));
        }
        let capacity = if devices.is_empty() {
            0
        } else {
            MAX_BLOCK_NOTES
        };
        Ok(Self {
            devices,
            a: Vec::with_capacity(capacity),
            b: Vec::with_capacity(capacity),
            order: Vec::with_capacity(capacity),
            clock: 0,
            tempo: tempo.clone(),
            sample_rate,
            overflowed: false,
            held: None,
        })
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Generated pairs can reuse their source ID without retaining its clip duration.
    pub fn preserves_note_lengths(&self) -> bool {
        self.devices.iter().all(|device| {
            device.settings.bypassed
                || !matches!(
                    device.settings.kind,
                    MidiEffectKind::Arpeggiator
                        | MidiEffectKind::NoteLength
                        | MidiEffectKind::Chord
                )
        })
    }

    /// Conservative post-roll after the last input note-off. Pass an upper bound on
    /// authored note duration in beats. Arp Hold can keep playing until transport stops.
    pub fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        self.tail_with_automation(MidiTail::new(max_note_beats), |_, _| None)
            .map(|tail| tail.frames)
    }

    /// Resolve each parameter against the lane that drives this device.
    pub fn tail_with_automation(
        &self,
        mut tail: MidiTail,
        bounds: impl Fn(usize, usize) -> Option<[f32; 2]>,
    ) -> Option<MidiTail> {
        if !tail.note_beats.is_finite() || tail.note_beats < 0.0 {
            return None;
        }
        let rate = self.sample_rate;
        // A duration converted at the fastest tempo may finish at the slowest.
        let mut shortest = f64::INFINITY;
        let mut longest: f64 = 0.;
        for beat in self.tempo.change_beats() {
            for bpm in [self.tempo.bpm_at(beat), self.tempo.bpm_before(beat)] {
                let spb = rate * 60. / bpm;
                shortest = shortest.min(spb);
                longest = longest.max(spb);
            }
        }
        for (slot, device) in self.devices.iter().enumerate() {
            if device.settings.bypassed {
                continue;
            }
            let range = |index| bounds(slot, index).unwrap_or([device.settings.params[index]; 2]);
            let extra = match device.settings.kind {
                MidiEffectKind::Arpeggiator => {
                    let (extra, length) = arp::tail_beats(range, rate, shortest)?;
                    tail.note_beats = length;
                    extra * longest
                }
                MidiEffectKind::Chord => f64::from(range(6)[1].clamp(0.0, 200.0)) * 0.006 * rate,
                MidiEffectKind::NoteLength => {
                    let (extra, length) =
                        length::tail_beats(range, tail.note_beats, rate, shortest);
                    tail.note_beats = length;
                    extra * longest
                }
                MidiEffectKind::Random if range(0)[1] > 0.0 => {
                    f64::from(range(3)[1].clamp(0.0, 1.0)) * 0.1 * rate
                }
                _ => 0.0,
            };
            tail.frames = tail.frames.checked_add(extra.ceil() as u64)?;
        }
        Some(tail)
    }

    /// Capture note ownership across each processor boundary for offline graph edits.
    pub fn capture_held_boundaries(&mut self) {
        if self.held.is_none() {
            self.held = Some(
                (0..=self.devices.len())
                    .map(|_| HeldAtBoundary::new())
                    .collect(),
            );
        }
    }

    /// Notes crossing a boundary, when the destination can represent them by pitch.
    pub fn held_by_pitch_at(&self, boundary: usize) -> Option<[Option<MidiEvent>; 128]> {
        self.held.as_ref()?.get(boundary)?.single_notes_by_pitch()
    }

    pub fn held_pitch_mask_at(&self, boundary: usize) -> Option<u128> {
        let held = self.held.as_ref()?.get(boundary)?;
        if held.overflow {
            return None;
        }
        Some(
            held.notes
                .iter()
                .fold(0, |mask, note| mask | (1u128 << note.pitch)),
        )
    }

    /// Reuse playback state for an unchanged chain, retaining its prepared observers.
    pub fn continue_midi_routing_from(&mut self, previous: &mut Self) {
        for slot in 0..self.devices.len() {
            self.continue_processor(slot, previous, slot);
        }
    }

    /// Move a processor's runtime state into a prepared slot for the same authored device.
    pub fn continue_processor(&mut self, slot: usize, previous: &mut Self, old_slot: usize) {
        let (Some(next), Some(old)) = (
            self.devices.get_mut(slot),
            previous.devices.get_mut(old_slot),
        ) else {
            return;
        };
        next.take_writes(old);
        if self.sample_rate != previous.sample_rate
            || next.settings.kind != old.settings.kind
            || next.settings.bypassed != old.settings.bypassed
        {
            next.publish();
            return;
        }
        self.clock = previous.clock;
        std::mem::swap(&mut next.effect, &mut old.effect);
        if let (Effect::Scale(next), Effect::Scale(prepared)) = (&mut next.effect, &mut old.effect)
        {
            std::mem::swap(&mut next.window, &mut prepared.window);
            std::mem::swap(&mut next.writes, &mut prepared.writes);
        }
        if let (Effect::Random(next), Effect::Random(prepared)) =
            (&mut next.effect, &mut old.effect)
        {
            next.continue_observation(prepared);
        }
        next.restart_pending |= std::mem::take(&mut old.restart_pending);
        if let Some(observer) = &old.observer {
            next.restart_pending |= observer.take_restart();
        }
        next.publish();
        if let (Some(next), Some(old)) = (&mut self.held, &previous.held) {
            // Adjacent moves may share an input/output boundary. Copy within fixed capacity.
            for (target, source) in [(slot + 1, old_slot + 1), (0, old_slot)]
                .into_iter()
                .take(if slot == 0 { 2 } else { 1 })
            {
                next[target].notes.clear();
                next[target].notes.extend_from_slice(&old[source].notes);
                next[target].overflow = old[source].overflow;
            }
        }
    }

    /// Retain the destination graph's prepared readers when carrying the whole chain.
    pub fn adopt_observers_from(&mut self, prepared: &mut Self) {
        for (active, prepared) in self.devices.iter_mut().zip(&mut prepared.devices) {
            if prepared.observer.is_none() || active.settings.kind != prepared.settings.kind {
                continue;
            }
            if let Some(observer) = &active.observer {
                active.restart_pending |= observer.take_restart();
                if let Some(prepared) = &prepared.observer {
                    prepared.keep(observer.kept());
                }
            }
            std::mem::swap(&mut active.observer, &mut prepared.observer);
            if let (Effect::Random(active), Effect::Random(prepared)) =
                (&mut active.effect, &mut prepared.effect)
            {
                active.continue_observation(prepared);
            }
            active.publish();
        }
    }

    pub fn kind(&self, index: usize) -> Option<MidiEffectKind> {
        self.devices.get(index).map(|device| device.settings.kind)
    }

    /// Attaches a reader during graph preparation. Render-thread writes are lock-free.
    pub fn observe(&mut self, index: usize) -> Option<MidiEffectObserver> {
        let device = self.devices.get_mut(index)?;
        let capacity = match device.settings.kind {
            MidiEffectKind::Arpeggiator => 36,
            MidiEffectKind::Chord => 18,
            MidiEffectKind::Scale => 32,
            MidiEffectKind::NoteLength => 7,
            MidiEffectKind::Velocity => 25,
            MidiEffectKind::Random => random::SCOPE_CAPACITY,
        };
        if let Effect::Random(effect) = &mut device.effect {
            effect.enable_observation();
        }
        let observer = device
            .observer
            .get_or_insert_with(|| MidiEffectObserver::new(device.settings.kind, capacity))
            .clone();
        device.publish();
        Some(observer)
    }

    /// Re-anchor the Arp to the first beat of its next processing block.
    pub fn restart_arp(&mut self, index: usize) -> bool {
        let Some(device) = self.devices.get_mut(index) else {
            return false;
        };
        if device.settings.bypassed || device.settings.kind != MidiEffectKind::Arpeggiator {
            return false;
        }
        device.restart_pending = true;
        true
    }

    pub fn observer(&self, index: usize) -> Option<&MidiEffectObserver> {
        self.devices.get(index)?.observer.as_ref()
    }

    /// Updates a live device parameter without resetting held notes or pending events.
    pub fn set_parameter(&mut self, device: usize, param: usize, value: f32) -> bool {
        self.devices
            .get_mut(device)
            .is_some_and(|device| device.play_parameter(param, value))
    }

    /// Hold a parameter over playback, or return it to the latest played value.
    pub fn preview_parameter(&mut self, device: usize, param: usize, value: Option<f32>) {
        if let Some(device) = self.devices.get_mut(device) {
            device.touch_parameter(param, value);
        }
    }

    /// Latest Arp CC lane output. The host resolves the destination and applies the depth.
    pub fn cc_value(&self, device: usize) -> Option<f32> {
        self.step_cc(device).map(StepCc::latest)
    }

    pub fn step_cc(&self, device: usize) -> Option<&StepCc> {
        match &self.devices.get(device)?.effect {
            Effect::Arp(arp) => Some(&arp.cc),
            _ => None,
        }
    }

    /// Saves positional parameters along with the original project metadata.
    pub fn device_state(&self, index: usize) -> Option<Value> {
        self.devices
            .get(index)
            .map(|device| device.settings.snapshot())
    }

    /// Sets device bypass. A running host can reset the chain and release instrument
    /// voices at the next graph revision, as Nota does when toggling device bypass.
    pub fn set_bypassed(&mut self, index: usize, bypassed: bool) -> bool {
        let Some(device) = self.devices.get_mut(index) else {
            return false;
        };
        device.settings.bypassed = bypassed;
        true
    }

    /// Count and last twelve input/output velocity pairs, in chronological order.
    pub fn velocity_stats(&self, index: usize) -> Option<(u32, [(u8, u8); 12])> {
        match &self.devices.get(index)?.effect {
            Effect::Velocity(effect) => Some(effect.stats()),
            _ => None,
        }
    }

    pub fn reset(&mut self) {
        if let Some(held) = &mut self.held {
            for boundary in held {
                boundary.notes.clear();
                boundary.overflow = false;
            }
        }
        for device in &mut self.devices {
            device.effect.reset();
            device.publish();
        }
    }

    /// Count a chain inside an instrument rack from its first playback. The pinned engine resets
    /// only a track's own devices on their first block (RenderMidiAndSynth.cpp:654-661).
    pub fn nested(mut self) -> Self {
        self.forget_roll();
        self
    }

    /// The transport was stopped while the last blocks ran, so the reset of a seek that follows
    /// starts no new Random pass (RenderBlockLoop.cpp:429-445).
    pub fn forget_roll(&mut self) {
        for device in &mut self.devices {
            if let Effect::Random(random) = &mut device.effect {
                random.forget_roll();
            }
        }
    }

    pub fn set_sample_phase(&mut self, phase: f64) {
        self.tempo.set_sample_phase(phase);
    }

    /// The host's call around the next frames. Without one every span follows the tempo map.
    pub fn set_call(&mut self, call: Option<MidiCall>) {
        for device in &mut self.devices {
            device.call = call;
        }
    }

    /// The part of the call between two splits of this device's own automation.
    pub fn set_device_call(&mut self, slot: usize, call: MidiCall) {
        if let Some(device) = self.devices.get_mut(slot) {
            device.call = Some(call);
        }
    }

    /// A transport loop wrap shifts beat-clock state but preserves the pending real-time events.
    pub fn time_jump(&mut self, delta_beats: f64) {
        if delta_beats.is_finite() {
            for device in &mut self.devices {
                device.effect.time_jump(delta_beats);
            }
        }
    }

    pub fn process(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        emit: impl FnMut(MidiEvent),
    ) {
        self.process_with_note_lengths(start_frame, frames, input, |_| None, emit);
    }

    pub fn process_with_note_lengths(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_duration: impl Fn(u64) -> Option<f64>,
        emit: impl FnMut(MidiEvent),
    ) {
        self.process_limited(
            start_frame,
            frames,
            input,
            MAX_BLOCK_NOTES,
            note_duration,
            emit,
        );
    }

    /// Applies the note-buffer limit to each effect. Controller events use their own path.
    pub fn process_limited(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        note_duration: impl Fn(u64) -> Option<f64>,
        mut emit: impl FnMut(MidiEvent),
    ) {
        self.process_limited_observed(
            start_frame,
            frames,
            input,
            note_limit,
            (note_duration, |_| false),
            |event, _| emit(event),
            |_| {},
        );
    }

    /// Report device output activity and distinguish releases of previously rendered voices
    /// from releases balanced by an onset in the current chain.
    #[allow(clippy::too_many_arguments)]
    pub fn process_limited_observed(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        (note_duration, is_replay): (impl Fn(u64) -> Option<f64>, impl Fn(MidiEvent) -> bool),
        mut emit: impl FnMut(MidiEvent, bool),
        mut pulse: impl FnMut(usize),
    ) -> bool {
        self.overflowed = false;
        if frames == 0 {
            return true;
        }
        if self.devices.is_empty() {
            input
                .iter()
                .copied()
                .filter(|e| e.frame_offset < frames)
                .for_each(|event| emit(event, false));
            return true;
        }
        let mut limit = note_limit.min(MAX_BLOCK_NOTES);
        let mut start = 0;
        let mut origin = 0;
        let mut last_reset = None;
        for (index, event) in input.iter().enumerate() {
            if event.frame_offset >= frames || event.kind != MidiEventKind::AllNotesOff {
                continue;
            }
            let end = event.frame_offset;
            if end > origin {
                limit -= self.segment(
                    start_frame,
                    origin,
                    end - origin,
                    &input[start..index],
                    limit,
                    (&note_duration, &is_replay),
                    &mut emit,
                    &mut pulse,
                );
            }
            if last_reset != Some(end) {
                self.reset();
                last_reset = Some(end);
            }
            emit(*event, false);
            origin = end;
            start = index + 1;
        }
        self.segment(
            start_frame,
            origin,
            frames - origin,
            &input[start..],
            limit,
            (&note_duration, &is_replay),
            &mut emit,
            &mut pulse,
        );
        !self.overflowed
    }

    /// Processes a block and returns whether every generated event fit the effect buffers.
    pub fn process_limited_checked(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        note_duration: impl Fn(u64) -> Option<f64>,
        emit: impl FnMut(MidiEvent),
    ) -> bool {
        self.process_limited(start_frame, frames, input, note_limit, note_duration, emit);
        !self.overflowed
    }

    #[allow(clippy::too_many_arguments)]
    fn segment(
        &mut self,
        start_frame: u64,
        origin: u32,
        frames: u32,
        input: &[MidiEvent],
        limit: usize,
        (note_duration, is_replay): (&impl Fn(u64) -> Option<f64>, &impl Fn(MidiEvent) -> bool),
        emit: &mut impl FnMut(MidiEvent, bool),
        pulse: &mut impl FnMut(usize),
    ) -> usize {
        let frame = start_frame.saturating_add(u64::from(origin));
        let fixed = !self.tempo.has_tempo_lane();
        let beat = if fixed {
            let spb = self.sample_rate * 60.0 / self.tempo.bpm_at(0.0);
            (frame as f64 + self.tempo.sample_phase()) / spb
        } else {
            self.tempo.frame_to_beat(frame, self.sample_rate)
        };
        let block = Block {
            tempo: &self.tempo,
            call: None,
            frame,
            clock: self.clock,
            frames,
            beat,
            spb: self.sample_rate * 60.0 / self.tempo.clock_bpm(beat),
            sample_rate: self.sample_rate,
            fixed,
        };
        self.clock = block.end();
        let input = input
            .iter()
            .copied()
            .filter(|e| (origin..origin + frames).contains(&e.frame_offset));
        let notes = input
            .clone()
            .filter_map(|e| Note::input(e, note_duration, origin, is_replay(e)));
        if let Some(held) = &mut self.held {
            held[0].update(notes.clone());
        }
        let (first, rest) = self.devices.split_first_mut().unwrap();
        self.a.clear();
        first.process(
            block,
            notes,
            &mut Output {
                notes: &mut self.a,
                limit,
                overflowed: &mut self.overflowed,
            },
        );
        if let Some(held) = &mut self.held {
            held[1].update(self.a.iter().copied());
        }
        if !self.a.is_empty() {
            pulse(0);
        }
        for (index, device) in rest.iter_mut().enumerate() {
            self.b.clear();
            device.process(
                block,
                self.a.iter().copied(),
                &mut Output {
                    notes: &mut self.b,
                    limit,
                    overflowed: &mut self.overflowed,
                },
            );
            if let Some(held) = &mut self.held {
                held[index + 2].update(self.b.iter().copied());
            }
            if !self.b.is_empty() {
                pulse(index + 1);
            }
            std::mem::swap(&mut self.a, &mut self.b);
        }
        self.order.clear();
        self.order.extend(0..self.a.len());
        self.order.sort_unstable_by_key(|&i| {
            let note = self.a[i];
            // A live press can be replayed and released at frame zero after a graph edit.
            // Keep both edges in input order, including a release followed by a retrigger.
            let priority = if note.id & (1 << 63) != 0 {
                LIVE_NOTE_PRIORITY
            } else {
                note.event(origin).kind.order_priority()
            };
            (note.offset, priority, i)
        });
        self.release_after_own_onset();
        let mut other = input
            .filter(|e| {
                !matches!(
                    e.kind,
                    MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. }
                )
            })
            .peekable();
        for &index in &self.order {
            let generated = self.a[index];
            let note = generated.event(origin);
            while other.peek().is_some_and(|e| {
                (e.frame_offset, e.kind.order_priority())
                    <= (note.frame_offset, note.kind.order_priority())
            }) {
                emit(other.next().unwrap(), false);
            }
            emit(
                note,
                !generated.is_on() && generated.releases_replayed_voice,
            );
        }
        other.for_each(|event| emit(event, false));
        self.order.len()
    }

    /// Releases go before onsets on a shared frame, so that a note can end where the next one
    /// starts. A note that starts and ends on one frame keeps the order the device sent, since
    /// nothing would stop it otherwise.
    fn release_after_own_onset(&mut self) {
        let mut frame = 0;
        while frame < self.order.len() {
            let offset = self.a[self.order[frame]].offset;
            let end = frame + self.order[frame..].partition_point(|&i| self.a[i].offset == offset);
            let onsets = frame + self.order[frame..end].partition_point(|&i| !self.a[i].on);
            for release in (frame..onsets).rev() {
                let index = self.order[release];
                let note = self.a[index];
                let onset = self.order[onsets..end]
                    .iter()
                    .rposition(|&i| i < index && self.a[i].id == note.id && self.a[i].key(note));
                if let Some(onset) = onset {
                    self.order[release..=onsets + onset].rotate_left(1);
                }
            }
            frame = end;
        }
    }
}

const LIVE_NOTE_PRIORITY: u8 = 5;

fn u01(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1664525).wrapping_add(1013904223);
    (*state >> 8) as f32 / 16777216.0
}
