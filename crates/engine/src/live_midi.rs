// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

use ndms_instruments::{MosaicReadback, SAMPLE_PLAYHEADS};
use ndms_midi::{MidiEvent, MidiEventKind};
pub use ndms_midi::{MidiEvent as MidiWireEvent, MidiEventKind as LiveMidiKind};

use crate::{
    Frame, RenderError, Renderer, TrackSource, rack::TrackInstrument, track_cell::TrackCell,
};

mod pressed;
mod scopes;
pub use ndms_instruments::TwinInput;
use pressed::{PitchMask, PressedKeys};
use scopes::{GrainScope, OutputTap};

pub const LIVE_MIDI_CAPACITY: usize = 1024;
const MIDI_PITCHES: usize = 128;

#[derive(Clone, Copy, Debug)]
pub struct LiveMidiEvent {
    event: MidiEvent,
    revision: u64,
    addressed_controller: bool,
    replayed: bool,
    carried_release: bool,
    retrigger: bool,
    excluded_rack_chains: u128,
}

impl LiveMidiEvent {
    pub fn new(event: MidiEvent) -> Self {
        Self {
            event,
            revision: 0,
            addressed_controller: false,
            replayed: false,
            carried_release: false,
            retrigger: false,
            excluded_rack_chains: 0,
        }
    }

    pub fn replays(self, event: MidiEvent) -> bool {
        self.replayed && self.event == event
    }

    /// A MIDI effect may change the pitch, velocity or due frame of the same live press.
    pub fn replays_note(self, event: MidiEvent) -> bool {
        self.replayed && matches!(event.kind, MidiEventKind::NoteOn { .. }) && self.same_note(event)
    }

    fn same_note(self, event: MidiEvent) -> bool {
        let MidiEventKind::NoteOn { note_id, .. } = self.event.kind else {
            return false;
        };
        self.event.track == event.track
            && self.event.channel == event.channel
            && self.event.role == event.role
            && matches!(event.kind, MidiEventKind::NoteOn { note_id: candidate, .. }
                | MidiEventKind::NoteOff { note_id: candidate, .. } if candidate == note_id)
    }

    /// Return true when the queued event was sent on an explicit MIDI channel.
    pub fn addresses(self, event: MidiEvent) -> bool {
        self.addressed_controller && self.event == event
    }

    pub(crate) fn is_explicit_panic(self, event: MidiEvent) -> bool {
        !self.replayed && event.kind == MidiEventKind::AllNotesOff && self.event == event
    }

    pub(crate) fn excludes_rack_event(self, chain: usize, event: &MidiEvent) -> bool {
        self.excluded_rack_chains & (1 << chain) != 0
            && self.event.track == event.track
            && self.event.channel == event.channel
            && matches!((self.event.kind, event.kind),
                (MidiEventKind::NoteOn { note_id: a, .. }, MidiEventKind::NoteOn { note_id: b, .. }) if a == b)
    }

    /// Stamp the press before delivering it to a realtime renderer.
    pub fn at_graph_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Address the event to the track's index in a later graph.
    pub fn on_track(mut self, track: usize) -> Self {
        self.event.track = track;
        self
    }

    pub fn track(self) -> usize {
        self.event.track
    }

    pub fn is_key_release(self) -> bool {
        matches!(
            self.event.kind,
            MidiEventKind::NoteOff { .. } | MidiEventKind::NoteOn { velocity: 0.0, .. }
        )
    }

    /// Whether dropping this event could leave a note or pedal held.
    pub fn releases_hold(self) -> bool {
        matches!(
            self.event.kind.with_normalized_controller(),
            MidiEventKind::Controller {
                controller: 64..=67,
                value: 0.0..0.5,
                ..
            } | MidiEventKind::NoteOff { .. }
                | MidiEventKind::NoteOn { velocity: 0.0, .. }
                | MidiEventKind::AllNotesOff
        )
    }

    fn is_valid_wire(self) -> bool {
        if self.addressed_controller
            && !matches!(self.event.kind, MidiEventKind::ControlChange { .. })
        {
            return false;
        }
        match self.event.kind {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => pitch <= 127 && (0.0..=1.0).contains(&velocity),
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => pitch <= 127 && velocity <= 127,
            MidiEventKind::Controller {
                controller, value, ..
            } => ndms_midi::valid_controller_value(controller, value),
            MidiEventKind::ControlChange { controller, value } => controller <= 127 && value <= 127,
            MidiEventKind::PolyPressure { pitch, value } => pitch <= 127 && value <= 127,
            MidiEventKind::ChannelPressure { value } => value <= 127,
            MidiEventKind::PitchBend { value } => value <= 16383,
            MidiEventKind::ProgramChange { program } => program <= 127,
            MidiEventKind::Expression { pitch, value, .. } => pitch <= 127 && value.is_finite(),
            MidiEventKind::Articulation { .. } | MidiEventKind::AllNotesOff => true,
            MidiEventKind::ArticulationAction { .. } | MidiEventKind::AddressedPedal { .. } => {
                false
            }
        }
    }

    /// A channel-addressed CC changes the instrument without moving its shared CC meter.
    pub fn addressed_controller(event: MidiEvent) -> Self {
        Self {
            event,
            revision: 0,
            addressed_controller: true,
            replayed: false,
            carried_release: false,
            retrigger: false,
            excluded_rack_chains: 0,
        }
    }
}
const CONTROLLERS: usize = 130;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LiveMidiError {
    #[error("the pending live MIDI queue is full")]
    Full,
    #[error("live MIDI requires an instrument destination and zero sample offset")]
    Destination,
}

pub struct ControllerReceipts {
    values: Vec<[AtomicU32; CONTROLLERS]>,
    pressed: Vec<PitchMask>,
    /// The mod wheel as live input last moved it, until the project takes the position.
    mod_wheels: Vec<AtomicU32>,
}

impl ControllerReceipts {
    /// Where live input left the mod wheel since the last call. Clip events do not count.
    pub fn take_mod_wheel(&self, track: usize) -> Option<f32> {
        let moved = self
            .mod_wheels
            .get(track)?
            .swap(f32::NAN.to_bits(), Relaxed);
        Some(f32::from_bits(moved)).filter(|value| value.is_finite())
    }

    /// Live input pitches on the addressed track, independent of playback and sustain.
    pub fn pressed_pitches(&self, track: usize) -> u128 {
        self.pressed.get(track).map_or(0, PitchMask::read)
    }

    pub fn get(&self, track: usize, controller: u8) -> Option<f32> {
        let value = self.values.get(track)?.get(usize::from(controller))?;
        let value = f32::from_bits(value.load(Relaxed));
        value.is_finite().then_some(value)
    }
}

/// Shared instrument telemetry published by the renderer after processing a track.
pub struct InstrumentReadback {
    tracks: Vec<TrackReadback>,
}

struct TrackReadback {
    twin: Option<Arc<TwinInput>>,
    sounding: [AtomicU64; 2],
    playheads: [AtomicU32; SAMPLE_PLAYHEADS],
    active_voices: AtomicI32,
    held_notes: [AtomicU8; MIDI_PITCHES],
    held_count: AtomicU8,
    grain_scope: Option<Box<GrainScope>>,
    synth_scope: Option<ndms_instruments::InstrumentScope>,
    actions: Option<ndms_effects::ActionSender>,
    pitch_wheel: Option<ndms_instruments::PitchWheel>,
    output: Option<OutputTap>,
    mosaic: Option<MosaicReadback>,
}

impl TrackReadback {
    fn new(mut instrument: Option<&mut TrackInstrument>) -> Self {
        let synth_scope = instrument
            .as_deref_mut()
            .and_then(TrackInstrument::observe_synth_scope);
        let actions = instrument
            .as_deref_mut()
            .and_then(TrackInstrument::instrument_actions);
        let pitch_wheel = instrument
            .as_deref_mut()
            .and_then(TrackInstrument::pitch_wheel);
        let instrument = instrument.as_deref();
        Self {
            synth_scope,
            actions,
            pitch_wheel,
            twin: instrument.and_then(TrackInstrument::twin_input),
            sounding: Default::default(),
            playheads: std::array::from_fn(|_| AtomicU32::new((-1.0_f32).to_bits())),
            active_voices: AtomicI32::new(
                instrument
                    .and_then(TrackInstrument::active_voices)
                    .map_or(-1, |count| count as i32),
            ),
            held_notes: std::array::from_fn(|_| AtomicU8::new(0)),
            held_count: AtomicU8::new(0),
            grain_scope: instrument
                .filter(|instrument| instrument.has_grain_scope())
                .map(|_| Box::default()),
            output: instrument.map(|_| OutputTap::default()),
            mosaic: instrument
                .and_then(TrackInstrument::mosaic_readback)
                .cloned(),
        }
    }
}

impl InstrumentReadback {
    pub fn twin_input(&self, track: usize) -> Option<&Arc<TwinInput>> {
        self.tracks.get(track)?.twin.as_ref()
    }

    pub fn lfo_playback(
        &self,
        track: usize,
        part: usize,
        lfo: usize,
    ) -> Option<ndms_instruments::LfoPlayback> {
        let scope = self.tracks.get(track)?.synth_scope.as_ref()?;
        scope.lfo_playback(part, lfo)
    }

    pub fn mosaic(&self, track: usize) -> Option<&MosaicReadback> {
        self.tracks.get(track)?.mosaic.as_ref()
    }

    pub fn instrument_actions(&self, track: usize) -> Option<&ndms_effects::ActionSender> {
        self.tracks.get(track)?.actions.as_ref()
    }

    /// The pitch wheel on the card of a track's own instrument.
    pub fn pitch_wheel(&self, track: usize) -> Option<&ndms_instruments::PitchWheel> {
        self.tracks.get(track)?.pitch_wheel.as_ref()
    }

    pub fn instrument_scope(&self, track: usize) -> Option<&ndms_instruments::InstrumentScope> {
        self.tracks.get(track)?.synth_scope.as_ref()
    }

    pub fn scope(&self, track: usize, output: &mut [f32]) -> usize {
        let Some(track) = self.tracks.get(track) else {
            return 0;
        };
        if let Some(scope) = &track.synth_scope {
            scope.read(output)
        } else {
            track
                .grain_scope
                .as_ref()
                .map_or(0, |scope| scope.read(output))
        }
    }

    pub fn bind_device_telemetry(&self, policy: &ndms_effects::DeviceTelemetryPolicy) {
        for scope in self
            .tracks
            .iter()
            .filter_map(|track| track.synth_scope.as_ref())
        {
            scope.bind_device_telemetry(policy);
        }
    }

    pub fn output(&self, track: usize, output: &mut [f32]) -> usize {
        self.tracks
            .get(track)
            .and_then(|track| track.output.as_ref())
            .map_or(0, |tap| tap.read(output))
    }

    pub fn sounding_notes(&self, track: usize) -> Option<[u64; 2]> {
        Some(
            self.tracks
                .get(track)?
                .sounding
                .each_ref()
                .map(|word| word.load(Relaxed)),
        )
    }

    pub fn sample_playheads(&self, track: usize) -> Option<[f32; SAMPLE_PLAYHEADS]> {
        Some(
            self.tracks
                .get(track)?
                .playheads
                .each_ref()
                .map(|value| f32::from_bits(value.load(Relaxed))),
        )
    }

    pub fn active_voices(&self, track: usize) -> Option<i32> {
        Some(self.tracks.get(track)?.active_voices.load(Relaxed))
    }

    pub fn held_notes(&self, track: usize, output: &mut [u8]) -> usize {
        let Some(readback) = self.tracks.get(track) else {
            return 0;
        };
        let count = usize::from(readback.held_count.load(Relaxed)).min(output.len());
        for (slot, pitch) in output[..count].iter_mut().zip(&readback.held_notes) {
            *slot = pitch.load(Relaxed);
        }
        count
    }
}

pub(crate) struct SoundingTrack {
    counts: [[u16; 16]; MIDI_PITCHES],
    bits: [u64; 2],
}

impl Default for SoundingTrack {
    fn default() -> Self {
        Self {
            counts: [[0; 16]; MIDI_PITCHES],
            bits: [0; 2],
        }
    }
}

impl SoundingTrack {
    fn update_pitch(&mut self, pitch: usize) {
        let mask = 1 << (pitch % 64);
        if self.counts[pitch].iter().any(|&count| count > 0) {
            self.bits[pitch / 64] |= mask;
        } else {
            self.bits[pitch / 64] &= !mask;
        }
    }

    fn observe(&mut self, events: &[MidiEvent], shared: &[AtomicU64; 2], channel_panic: bool) {
        let previous = self.bits;
        for event in events {
            let channel = if channel_panic {
                usize::from(event.channel)
            } else {
                0
            };
            if channel >= 16 {
                continue;
            }
            let (pitch, down) = match event.kind {
                MidiEventKind::NoteOn {
                    pitch, velocity, ..
                } => (pitch, velocity > 0.0),
                MidiEventKind::NoteOff { pitch, .. } => (pitch, false),
                MidiEventKind::AllNotesOff => {
                    if channel_panic {
                        for pitch in 0..self.counts.len() {
                            if self.counts[pitch][channel] != 0 {
                                self.counts[pitch][channel] = 0;
                                self.update_pitch(pitch);
                            }
                        }
                    } else {
                        *self = Self::default();
                    }
                    continue;
                }
                _ => continue,
            };
            let pitch = usize::from(pitch);
            let Some(counts) = self.counts.get_mut(pitch) else {
                continue;
            };
            let count = &mut counts[channel];
            if down {
                *count = count.saturating_add(1);
            } else {
                *count = count.saturating_sub(1);
            }
            self.update_pitch(pitch);
        }
        for (index, word) in shared.iter().enumerate() {
            if self.bits[index] != previous[index] {
                word.store(self.bits[index], Relaxed);
            }
        }
    }
}

struct InstrumentObserver {
    state: Vec<TrackCell<SoundingTrack>>,
    shared: Arc<InstrumentReadback>,
}

pub(crate) struct LiveMidi {
    pending: Vec<LiveMidiEvent>,
    pub(crate) replayed_notes: Vec<LiveMidiEvent>,
    receipts: Arc<ControllerReceipts>,
    pressed: Vec<PressedKeys>,
    instruments: Option<InstrumentObserver>,
    block_start: u64,
    block_len: usize,
    /// The transport frame held while only live input plays.
    pub(crate) parked: Option<u64>,
    engaged: bool,
}

impl LiveMidi {
    pub(crate) fn new(tracks: &[TrackSource]) -> Result<Self, RenderError> {
        let mut pending = Vec::new();
        pending
            .try_reserve_exact(LIVE_MIDI_CAPACITY)
            .map_err(RenderError::MidiAllocation)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(tracks.len())
            .map_err(RenderError::MidiAllocation)?;
        values.resize_with(tracks.len(), || {
            std::array::from_fn(|_| AtomicU32::new(f32::NAN.to_bits()))
        });
        let mut replayed_notes = Vec::new();
        replayed_notes
            .try_reserve_exact(LIVE_MIDI_CAPACITY)
            .map_err(RenderError::MidiAllocation)?;
        let mut pressed = Vec::new();
        pressed
            .try_reserve_exact(tracks.len())
            .map_err(RenderError::MidiAllocation)?;
        for track in tracks {
            pressed.push(PressedKeys::new(matches!(
                track,
                TrackSource::Instrument(_)
            ))?);
        }
        Ok(Self {
            pending,
            replayed_notes,
            receipts: Arc::new(ControllerReceipts {
                values,
                pressed: (0..tracks.len()).map(|_| PitchMask::default()).collect(),
                mod_wheels: (tracks.iter())
                    .map(|_| AtomicU32::new(f32::NAN.to_bits()))
                    .collect(),
            }),
            pressed,
            instruments: None,
            block_start: 0,
            block_len: 0,
            parked: None,
            engaged: false,
        })
    }

    /// Whether input for the track waits for the next block.
    pub(crate) fn has_pending(&self, track: usize) -> bool {
        self.pending.iter().any(|item| item.event.track == track)
    }

    /// Whether the track holds a live key or has input to play.
    pub(crate) fn plays(&self, track: usize) -> bool {
        self.receipts.pressed[track].read() != 0 || self.has_pending(track)
    }

    /// Exchange the sounding notes of a track with a look-ahead strip.
    pub(crate) fn swap_sounding(
        &mut self,
        track: usize,
        notes: &mut SoundingTrack,
    ) -> Option<&Arc<InstrumentReadback>> {
        let observer = self.instruments.as_mut()?;
        std::mem::swap(observer.state[track].get_mut(), notes);
        Some(&observer.shared)
    }

    /// Publish what the look-ahead worker plays where the track's readers look.
    pub(crate) fn share_readback(&mut self, shared: Option<&Arc<InstrumentReadback>>) {
        let Some(shared) = shared else {
            self.instruments = None;
            return;
        };
        let state = self.instruments.take().map_or_else(
            || {
                (0..self.pressed.len())
                    .map(|_| TrackCell::new(SoundingTrack::default()))
                    .collect()
            },
            |observer| observer.state,
        );
        self.instruments = Some(InstrumentObserver {
            state,
            shared: Arc::clone(shared),
        });
    }

    pub(crate) fn has_pressed_keys(&self) -> bool {
        self.receipts.pressed.iter().any(|keys| keys.read() != 0)
    }

    pub(crate) fn has_engaged_input(&self) -> bool {
        self.engaged
    }

    /// The pair names the track here and in the previous graph.
    pub(crate) fn continue_input_observation_from(
        &mut self,
        previous: &mut Self,
        (track, from): (usize, usize),
    ) {
        self.pressed[track]
            .continue_from(&mut previous.pressed[from], &self.receipts.pressed[track]);
        for (slot, old) in self.receipts.values[track]
            .iter()
            .zip(&previous.receipts.values[from])
        {
            slot.store(old.load(Relaxed), Relaxed);
        }
        if let Some(moved) = previous.receipts.take_mod_wheel(track) {
            self.receipts.mod_wheels[track].store(moved.to_bits(), Relaxed);
        }
    }

    pub(crate) fn continue_observation_from(
        &mut self,
        previous: &mut Self,
        (track, from): (usize, usize),
    ) {
        self.continue_input_observation_from(previous, (track, from));
        let (Some(next), Some(old)) = (&mut self.instruments, &mut previous.instruments) else {
            return;
        };
        std::mem::swap(&mut next.state[track], &mut old.state[from]);
        let next = &next.shared.tracks[track];
        let old = &old.shared.tracks[from];
        for (slot, old) in next.sounding.iter().zip(&old.sounding) {
            slot.store(old.load(Relaxed), Relaxed);
        }
        let held_count = old.held_count.load(Relaxed);
        for (slot, old) in next
            .held_notes
            .iter()
            .zip(&old.held_notes)
            .take(usize::from(held_count))
        {
            slot.store(old.load(Relaxed), Relaxed);
        }
        next.held_count.store(held_count, Relaxed);
        next.active_voices
            .store(old.active_voices.load(Relaxed), Relaxed);
    }

    pub(crate) fn finish_block(&mut self, frames: usize) {
        if frames != 0 {
            for item in self.pending.drain(..std::mem::take(&mut self.block_len)) {
                let event = item.event;
                if let MidiEventKind::Controller {
                    controller: 1,
                    value,
                    ..
                } = event.kind.with_normalized_controller()
                {
                    self.receipts.mod_wheels[event.track].store(value.to_bits(), Relaxed);
                }
                self.pressed[event.track].apply(
                    event,
                    item.revision,
                    &self.receipts.pressed[event.track],
                );
            }
            for item in &mut self.pending {
                item.carried_release = item.is_key_release();
            }
        }
    }

    pub(crate) fn reset(&mut self, release: bool) {
        self.pending.clear();
        self.block_len = 0;
        self.replayed_notes.clear();
        self.engaged = false;
        for (pressed, readback) in self.pressed.iter_mut().zip(&self.receipts.pressed) {
            pressed.clear(readback);
        }
        if let Some(observer) = &mut self.instruments {
            for (track, readback) in observer.state.iter_mut().zip(&observer.shared.tracks) {
                *track.get_mut() = SoundingTrack::default();
                if let Some(input) = &readback.twin {
                    input.interrupt();
                }
                for word in &readback.sounding {
                    word.store(0, Relaxed);
                }
                for playhead in &readback.playheads {
                    playhead.store((-1.0_f32).to_bits(), Relaxed);
                }
                if readback.active_voices.load(Relaxed) >= 0 {
                    readback.active_voices.store(0, Relaxed);
                }
                readback.held_count.store(0, Relaxed);
                if let Some(scope) = &readback.grain_scope {
                    scope.reset();
                }
                if let Some(output) = &readback.output {
                    output.reset();
                }
            }
        }
        for values in &self.receipts.values {
            for (controller, value) in values.iter().enumerate() {
                let next = if release
                    && matches!(controller, 64..=69 | 128 | 129)
                    && f32::from_bits(value.load(Relaxed)).is_finite()
                {
                    0.0_f32
                } else {
                    f32::NAN
                };
                value.store(next.to_bits(), Relaxed);
            }
        }
    }

    pub(crate) fn pending_at(&self, start: u64) -> &[LiveMidiEvent] {
        if start == self.block_start {
            &self.pending[..self.block_len]
        } else {
            &[]
        }
    }

    pub(crate) fn merge(&self, input: &mut Vec<MidiEvent>, track: usize, start: u64) -> bool {
        let pending = self.pending_at(start);
        if pending.is_empty() {
            return true;
        }
        let len = input.len();
        let offset_zero = input.partition_point(|event| event.frame_offset == 0);
        for event in pending
            .iter()
            .filter(|batch_item| batch_item.event.track == track)
        {
            if input.capacity() - input.len() < 1 + usize::from(event.retrigger) {
                return false;
            }
            let mut delivered = event.event;
            if event.retrigger
                && let MidiEventKind::NoteOn { note_id, pitch, .. } = delivered.kind
            {
                input.push(MidiEvent {
                    kind: MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity: 0,
                    },
                    ..delivered
                });
            }
            if event.addressed_controller
                && let MidiEventKind::ControlChange {
                    controller: controller @ (64 | 66),
                    value,
                } = delivered.kind
            {
                delivered.kind = MidiEventKind::AddressedPedal { controller, value };
            }
            input.push(delivered);
        }
        let inserted = input.len() - len;
        input[offset_zero..].rotate_right(inserted);
        true
    }

    /// # Safety
    /// No other thread may observe this track at the same time.
    pub(crate) unsafe fn observe(
        &self,
        track: usize,
        events: &[MidiEvent],
        (instrument, sounding): (&TrackInstrument, bool),
        frames: &[Frame],
    ) {
        if let Some(observer) = &self.instruments {
            let readback = &observer.shared.tracks[track];
            if sounding {
                let channel_panic = match instrument {
                    #[cfg(any(
                        unix,
                        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                    ))]
                    TrackInstrument::Hosted(_) => true,
                    _ => false,
                };
                // SAFETY: the caller observes this track alone.
                let state = unsafe { observer.state[track].write() };
                state.observe(events, &readback.sounding, channel_panic);
                if let Some(input) = &readback.twin {
                    input.publish(events);
                }
            }
            if let Some(positions) = instrument.sample_playheads() {
                for (published, position) in readback.playheads.iter().zip(positions) {
                    published.store(position.to_bits(), Relaxed);
                }
            }
            if let Some(count) = instrument.active_voices() {
                readback.active_voices.store(count as i32, Relaxed);
            }
            if let Some(scope) = &readback.grain_scope {
                scope.publish(instrument);
            }
            if let Some(output) = &readback.output {
                output.publish(frames);
            }
            if !events.is_empty() {
                let mut pitches = [0; MIDI_PITCHES];
                let count = instrument.held_notes(&mut pitches);
                for (published, pitch) in readback.held_notes.iter().zip(pitches[..count].iter()) {
                    published.store(*pitch, Relaxed);
                }
                readback.held_count.store(count as u8, Relaxed);
            }
        }
        let mut pending = self.pending[..self.block_len]
            .iter()
            .filter(|item| item.event.track == track);
        for event in events {
            let (controller, value) = match event.kind.with_normalized_controller() {
                MidiEventKind::Controller {
                    controller, value, ..
                } => (controller, value),
                MidiEventKind::AllNotesOff => {
                    for controller in [64, 65, 66, 67, 68, 69, 128] {
                        let slot = &self.receipts.values[track][controller];
                        if !f32::from_bits(slot.load(Relaxed)).is_nan() {
                            slot.store(0.0_f32.to_bits(), Relaxed);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if event.frame_offset == 0
                && pending.clone().any(|item| item.event == *event)
                && pending
                    .find(|item| item.event == *event)
                    .is_some_and(|item| item.addressed_controller)
            {
                continue;
            }
            if let Some(slot) = self.receipts.values[track].get(usize::from(controller)) {
                slot.store(value.to_bits(), Relaxed);
            }
        }
    }
}

impl crate::instrument::MidiRender {
    pub(crate) fn begin_live_block(
        &mut self,
        start: u64,
        parked: Option<u64>,
        tracks: &[TrackSource],
        away: impl Fn(usize) -> bool,
    ) {
        self.live.block_start = start;
        self.live.parked = parked;
        // A tap at offset zero needs one whole callback of attack. Keep everything
        // after its release in FIFO order, even if modulation splits the callback.
        self.live.block_len = self.live.pending.len();
        let mut presses = 0_u128;
        let mut releases = 0_u128;
        for index in 0..self.live.pending.len() {
            let item = self.live.pending[index];
            if away(item.event.track) {
                self.live.block_len = index;
                break;
            }
            let (MidiEventKind::NoteOn { pitch, .. } | MidiEventKind::NoteOff { pitch, .. }) =
                item.event.kind
            else {
                continue;
            };
            if item.replayed {
                continue;
            }
            let bit = 1u128 << pitch;
            let earlier = &self.live.pending[..index];
            // Both an immediate release and another attack would obscure
            // this press. Replays are graph state, not new performances.
            let pressed = presses & bit != 0 && earlier.iter().any(|press| {
                !press.replayed && press.same_note(item.event)
                    && matches!(press.event.kind, MidiEventKind::NoteOn { pitch: held, velocity, .. } if held == pitch && velocity > 0.0)
            });
            let collision = if item.is_key_release() {
                if item.carried_release {
                    releases |= bit;
                }
                pressed
            } else {
                presses |= bit;
                // A carried release gets its own block before the next tap.
                pressed || releases & bit != 0 && earlier.iter().any(|release| {
                    release.carried_release
                        && item.same_note(release.event)
                        && matches!(release.event.kind, MidiEventKind::NoteOff { pitch: held, .. }
                            | MidiEventKind::NoteOn { pitch: held, .. } if held == pitch)
                })
            };
            // Close an earlier owner before reusing its ID, including on routed
            // tracks. A fresh off/on pair already contains this release.
            let track = item.event.track;
            let retrigger = !collision
                && !item.is_key_release()
                && self.live.pressed[track]
                    .owner_revision(item.event)
                    .is_some()
                && !earlier.iter().any(|e| {
                    e.event.track == track
                        && (e.event.kind == MidiEventKind::AllNotesOff
                            || (e.is_key_release()
                                && item.same_note(e.event)
                                && matches!(e.event.kind, MidiEventKind::NoteOff { pitch: held, .. }
                                    | MidiEventKind::NoteOn { pitch: held, .. } if held == pitch)))
                });
            if !collision && !retrigger {
                continue;
            }
            let preserves_edges = |track| {
                matches!(tracks.get(track), Some(TrackSource::Instrument(source))
                    if source.instrument.preserve_live_midi_edges())
            };
            if !preserves_edges(track) && !self.feeds(track, preserves_edges) {
                if collision {
                    self.live.block_len = index;
                    break;
                }
                self.live.pending[index].retrigger = true;
            }
        }
    }
}

impl Renderer {
    /// Opt into instrument readback before moving the renderer into a callback.
    pub fn observe_instruments(&mut self) -> Result<Option<Arc<InstrumentReadback>>, RenderError> {
        let Some(midi) = &mut self.midi else {
            return Ok(None);
        };
        let live = &mut midi.live;
        if let Some(observer) = &live.instruments {
            return Ok(Some(Arc::clone(&observer.shared)));
        }
        let tracks = live.receipts.values.len();
        let mut state = Vec::new();
        let mut shared = Vec::new();
        state
            .try_reserve_exact(tracks)
            .map_err(RenderError::MidiAllocation)?;
        shared
            .try_reserve_exact(tracks)
            .map_err(RenderError::MidiAllocation)?;
        state.resize_with(tracks, || TrackCell::new(SoundingTrack::default()));
        shared.extend(self.tracks.iter_mut().map(|track| {
            let instrument = match track {
                TrackSource::Instrument(source) => Some(&mut source.instrument),
                _ => None,
            };
            TrackReadback::new(instrument)
        }));
        let shared = Arc::new(InstrumentReadback { tracks: shared });
        live.instruments = Some(InstrumentObserver {
            state,
            shared: Arc::clone(&shared),
        });
        Ok(Some(shared))
    }

    pub fn instrument_readback(&self) -> Option<&InstrumentReadback> {
        Some(&self.midi.as_ref()?.live.instruments.as_ref()?.shared)
    }

    fn has_instrument(&self, track: usize) -> bool {
        match self.tracks.get(track) {
            Some(TrackSource::Instrument(_)) => true,
            // The look-ahead worker has it.
            Some(TrackSource::Silent) => self
                .ahead
                .as_ref()
                .is_some_and(|ahead| ahead.is_away(track)),
            _ => false,
        }
    }

    /// Stage one atomic broadcast batch for the first sample of the next nonempty block.
    pub fn queue_live_midi(&mut self, events: &[LiveMidiEvent]) -> Result<(), LiveMidiError> {
        if events.is_empty() {
            return Ok(());
        }
        if events.iter().any(|item| {
            let event = item.event;
            event.frame_offset != 0
                || event.role != 0
                || event.channel >= 16
                || !item.is_valid_wire()
                || !self.has_instrument(event.track)
        }) {
            return Err(LiveMidiError::Destination);
        }
        let midi = self.midi.as_mut().ok_or(LiveMidiError::Destination)?;
        if events.len() > LIVE_MIDI_CAPACITY - midi.live.pending.len() {
            return Err(LiveMidiError::Full);
        }
        for item in events {
            if matches!(
                item.event.kind,
                MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. }
            ) {
                midi.live
                    .replayed_notes
                    .retain(|queued| !queued.same_note(item.event));
                if matches!(item.event.kind, MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0)
                {
                    if item.replayed && midi.live.replayed_notes.len() < LIVE_MIDI_CAPACITY {
                        midi.live.replayed_notes.push(*item);
                    } else if !item.replayed {
                        midi.live
                            .pending
                            .retain(|queued| !queued.replays_note(item.event));
                    }
                }
            }
            if item.excluded_rack_chains == 0
                && matches!(item.event.kind, MidiEventKind::NoteOn { .. })
            {
                midi.live.pending.retain(|queued| {
                    queued.excluded_rack_chains == 0
                        || queued.event.track != item.event.track
                        || queued.event.channel != item.event.channel
                        || !matches!((queued.event.kind, item.event.kind),
                            (MidiEventKind::NoteOn { note_id: old, .. }, MidiEventKind::NoteOn { note_id: new, .. }) if old == new)
                });
            }
            midi.live.pending.push(*item);
        }
        midi.live.engaged = true;
        Ok(())
    }

    /// Compare a release with its exact press, including presses staged in this callback.
    /// No result means this renderer has no matching press. The caller checks the generation.
    pub fn continued_live_release(&self, item: LiveMidiEvent, revision: u64) -> Option<bool> {
        let (MidiEventKind::NoteOff { pitch, .. }
        | MidiEventKind::NoteOn {
            pitch,
            velocity: 0.0,
            ..
        }) = item.event.kind
        else {
            return None;
        };
        let live = &self.midi.as_ref()?.live;
        let origin = live.pending.iter().rev().find(|press| {
            matches!(press.event.kind, MidiEventKind::NoteOn { pitch: held, velocity, .. } if velocity > 0.0 && held == pitch)
                && press.same_note(item.event)
        }).map(|press| press.revision).or_else(|| {
            live.pressed.get(item.event.track)?.owner_revision(item.event)
        })?;
        Some(origin <= revision)
    }

    /// Free slots after retaining the previous callback's undelivered input.
    pub fn live_midi_available(&self) -> usize {
        LIVE_MIDI_CAPACITY - self.midi.as_ref().map_or(0, |midi| midi.live.pending.len())
    }

    pub fn has_pending_live_midi(&self) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|midi| !midi.live.pending.is_empty())
    }

    /// Transfer undispatched input between preparations of the same track layout.
    pub fn inherit_pending_live_midi(&mut self, previous: &mut Self) -> Result<(), LiveMidiError> {
        if let Some(midi) = &mut previous.midi {
            self.queue_live_midi(&midi.live.pending)?;
            midi.live.pending.clear();
        }
        Ok(())
    }

    /// Clone on the control thread before moving a renderer into an audio callback.
    pub fn controller_receipts(&self) -> Option<Arc<ControllerReceipts>> {
        self.midi
            .as_ref()
            .map(|midi| Arc::clone(&midi.live.receipts))
    }

    pub fn delivered_controller(&self, track: usize, controller: u8) -> Option<f32> {
        self.midi.as_ref()?.live.receipts.get(track, controller)
    }

    /// Restore a held note after rebuilding an offline graph, without duplicating pending input.
    pub fn resume_live_note(&mut self, event: LiveMidiEvent) {
        self.resume_live_note_excluding(event, 0);
    }

    pub fn resume_live_note_excluding(
        &mut self,
        mut event: LiveMidiEvent,
        excluded_rack_chains: u128,
    ) {
        let Some(midi) = &self.midi else { return };
        if !midi
            .live
            .pending
            .iter()
            .any(|queued| queued.event == event.event)
        {
            event.excluded_rack_chains = excluded_rack_chains;
            event.replayed = true;
            let _ = self.queue_live_midi(&[event]);
        }
    }

    /// Keep the stopped preview clock and the input that no block has read yet.
    pub(crate) fn continue_live_preview_with(
        &mut self,
        previous: &mut Self,
        track_after: impl Fn(usize) -> Option<usize>,
    ) {
        if let Some(midi) = &mut previous.midi {
            midi.live.pending.retain_mut(|queued| {
                let next = track_after(queued.event.track);
                next.map(|track| queued.event.track = track).is_some()
            });
        }
        self.continue_live_preview(previous);
    }

    pub(crate) fn continue_live_preview(&mut self, previous: &mut Self) {
        self.preview_frame = previous.preview_frame;
        self.routing_tail = previous.routing_tail;
        let _ = self.inherit_pending_live_midi(previous);
        if let (Some(next), Some(old)) = (&mut self.midi, &previous.midi) {
            next.live.engaged |= old.live.engaged;
        }
    }

    fn has_audible_preview(&self) -> bool {
        self.routing_tail != 0 || self.has_sounding_preview()
    }

    fn has_sounding_preview(&self) -> bool {
        self.effects.has_ringing_inserts()
            || self.bypass_fade_pending
            || self.modulation.is_some()
            || self.has_live_input()
            || self.tracks.iter().any(|source| {
                let TrackSource::Instrument(source) = source else {
                    return false;
                };
                match &source.instrument {
                    TrackInstrument::Leaf(instrument) => instrument.audition_active(),
                    TrackInstrument::Rack(rack, _) => {
                        rack.audition_active()
                            || rack.sounds_without_input()
                            || rack.has_ringing_effects()
                    }
                    _ => false,
                }
            })
    }

    fn needs_stopped_idle_render(&self) -> bool {
        self.effects.needs_stopped_idle_render(&self.tracks)
            || self.tracks.iter().any(|source| {
                let TrackSource::Instrument(source) = source else {
                    return false;
                };
                match &source.instrument {
                    TrackInstrument::Leaf(instrument) => instrument.needs_stopped_idle_render(),
                    TrackInstrument::Rack(rack, _) => rack.needs_stopped_idle_render(),
                    _ => false,
                }
            })
    }

    /// Whether a player has used this renderer since it last released its voices.
    pub fn has_live_input(&self) -> bool {
        self.midi
            .as_ref()
            .is_some_and(|midi| midi.live.has_engaged_input())
    }

    pub fn has_live_preview(&self) -> bool {
        self.has_audible_preview() || self.needs_stopped_idle_render()
    }

    /// Process live voices and the existing mixer while keeping the arrangement playhead still.
    /// Cue, when supplied, must have the Main buffer length.
    pub fn process_live_preview(&mut self, main: &mut [Frame], cue: Option<&mut [Frame]>) {
        self.process_live_preview_with_track_monitor(main, cue, None);
    }

    pub fn process_live_preview_with_track_monitor(
        &mut self,
        main: &mut [Frame],
        mut cue: Option<&mut [Frame]>,
        monitor: Option<&mut crate::MonitorSource<'_>>,
    ) {
        if !main.is_empty() {
            self.end_loop_fade();
            if self.mixer.has_automation() {
                self.mixer.hold_automation_at(Some(self.position));
            }
        }
        let sounding =
            monitor.is_some() || !self.stopped_click.is_empty() || self.has_sounding_preview();
        let audible = sounding || self.routing_tail != 0;
        if (!audible && !self.needs_stopped_idle_render())
            || cue.as_ref().is_some_and(|cue| cue.len() != main.len())
        {
            main.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
            return;
        }
        // Nota renders its graph while it is stopped too, so the delay lines run empty.
        self.routing_tail = if sounding {
            self.mixer.tail_frames()
        } else {
            self.routing_tail.saturating_sub(main.len() as u64)
        };
        let transport_frame = self.position;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(clock) = &self.hosted_clock {
            clock.hold(Some(transport_frame));
        }
        self.position = self.preview_frame.unwrap_or(transport_frame);
        self.process_segments(
            main,
            cue.as_deref_mut(),
            (|_, _, _| {}, |_, _, _| {}),
            |_| {},
            Some(transport_frame),
            (monitor, false),
        );
        // A command taken in this span can start a loop.
        if !audible && !self.has_audible_preview() {
            main.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
        }
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if let Some(clock) = &self.hosted_clock {
            clock.hold(None);
        }
        let render_frame = self.position;
        self.position = transport_frame;
        self.preview_frame = Some(render_frame);
    }
}
