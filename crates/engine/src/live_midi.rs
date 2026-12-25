// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use ndms_midi::{MidiEvent, MidiEventKind};
pub use ndms_midi::{MidiEvent as MidiWireEvent, MidiEventKind as LiveMidiKind};

use crate::{Frame, RenderError, Renderer, TrackSource};

pub const LIVE_MIDI_CAPACITY: usize = 1024;

#[derive(Clone, Copy, Debug)]
pub struct LiveMidiEvent {
    event: MidiEvent,
    addressed_controller: bool,
}

impl LiveMidiEvent {
    pub fn new(event: MidiEvent) -> Self {
        Self {
            event,
            addressed_controller: false,
        }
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
            }
            | MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => pitch <= 127 && velocity <= 127,
            MidiEventKind::ControlChange { controller, value } => controller <= 127 && value <= 127,
            MidiEventKind::PolyPressure { pitch, value } => pitch <= 127 && value <= 127,
            MidiEventKind::ChannelPressure { value } => value <= 127,
            MidiEventKind::PitchBend { value } => value <= 16383,
            MidiEventKind::ProgramChange { program } => program <= 127,
            MidiEventKind::Expression { pitch, value, .. } => pitch <= 127 && value.is_finite(),
            MidiEventKind::Articulation { .. } | MidiEventKind::AllNotesOff => true,
        }
    }

    /// A channel-addressed CC changes the instrument without moving its shared CC meter.
    pub fn addressed_controller(event: MidiEvent) -> Self {
        Self {
            event,
            addressed_controller: true,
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
}

impl ControllerReceipts {
    pub fn get(&self, track: usize, controller: u8) -> Option<f32> {
        let value = self.values.get(track)?.get(usize::from(controller))?;
        let value = f32::from_bits(value.load(Relaxed));
        value.is_finite().then_some(value)
    }
}

/// Shared post-effect MIDI pitches published by an instrument track's renderer.
pub struct SoundingNotes {
    tracks: Vec<[AtomicU64; 2]>,
}

impl SoundingNotes {
    pub fn get(&self, track: usize) -> Option<[u64; 2]> {
        Some(
            self.tracks
                .get(track)?
                .each_ref()
                .map(|word| word.load(Relaxed)),
        )
    }
}

struct SoundingTrack {
    counts: [u16; 128],
    bits: [u64; 2],
}

impl Default for SoundingTrack {
    fn default() -> Self {
        Self {
            counts: [0; 128],
            bits: [0; 2],
        }
    }
}

impl SoundingTrack {
    fn observe(&mut self, events: &[MidiEvent], shared: &[AtomicU64; 2]) {
        let previous = self.bits;
        for event in events {
            let (pitch, down) = match event.kind {
                MidiEventKind::NoteOn {
                    pitch, velocity, ..
                } => (pitch, velocity > 0),
                MidiEventKind::NoteOff { pitch, .. } => (pitch, false),
                MidiEventKind::AllNotesOff => {
                    self.counts.fill(0);
                    self.bits = [0; 2];
                    continue;
                }
                _ => continue,
            };
            let pitch = usize::from(pitch);
            let Some(count) = self.counts.get_mut(pitch) else {
                continue;
            };
            if down {
                *count = count.saturating_add(1);
            } else {
                *count = count.saturating_sub(1);
            }
            let mask = 1 << (pitch % 64);
            if *count == 0 {
                self.bits[pitch / 64] &= !mask;
            } else {
                self.bits[pitch / 64] |= mask;
            }
        }
        for (index, word) in shared.iter().enumerate() {
            if self.bits[index] != previous[index] {
                word.store(self.bits[index], Relaxed);
            }
        }
    }
}

struct SoundingObserver {
    state: Vec<SoundingTrack>,
    shared: Arc<SoundingNotes>,
}

pub(crate) struct LiveMidi {
    pending: Vec<LiveMidiEvent>,
    receipts: Arc<ControllerReceipts>,
    sounding: Option<SoundingObserver>,
    block_start: u64,
    pub(crate) preview: bool,
    preview_frame: Option<u64>,
    engaged: bool,
}

impl LiveMidi {
    pub(crate) fn new(tracks: usize) -> Result<Self, RenderError> {
        let mut pending = Vec::new();
        pending
            .try_reserve_exact(LIVE_MIDI_CAPACITY)
            .map_err(RenderError::MidiAllocation)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(tracks)
            .map_err(RenderError::MidiAllocation)?;
        values.resize_with(tracks, || {
            std::array::from_fn(|_| AtomicU32::new(f32::NAN.to_bits()))
        });
        Ok(Self {
            pending,
            receipts: Arc::new(ControllerReceipts { values }),
            sounding: None,
            block_start: 0,
            preview: false,
            preview_frame: None,
            engaged: false,
        })
    }

    pub(crate) fn begin_block(&mut self, start: u64, preview: bool) {
        self.block_start = start;
        self.preview = preview;
    }

    pub(crate) fn finish_block(&mut self, frames: usize) {
        if frames != 0 {
            self.pending.clear();
        }
        if !self.preview {
            self.preview_frame = None;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.pending.clear();
        self.preview_frame = None;
        self.engaged = false;
        if let Some(sounding) = &mut self.sounding {
            for (track, bits) in sounding.state.iter_mut().zip(&sounding.shared.tracks) {
                *track = SoundingTrack::default();
                for word in bits {
                    word.store(0, Relaxed);
                }
            }
        }
        for values in &self.receipts.values {
            for value in values {
                value.store(f32::NAN.to_bits(), Relaxed);
            }
        }
    }

    pub(crate) fn merge(&self, input: &mut Vec<MidiEvent>, track: usize, start: u64) -> bool {
        if start != self.block_start || self.pending.is_empty() {
            return true;
        }
        let len = input.len();
        let offset_zero = input.partition_point(|event| event.frame_offset == 0);
        for event in self
            .pending
            .iter()
            .filter(|batch_item| batch_item.event.track == track)
        {
            if input.len() == input.capacity() {
                return false;
            }
            input.push(event.event);
        }
        let inserted = input.len() - len;
        input[offset_zero..].rotate_right(inserted);
        true
    }

    pub(crate) fn observe(&mut self, track: usize, events: &[MidiEvent]) {
        if let Some(sounding) = &mut self.sounding {
            sounding.state[track].observe(events, &sounding.shared.tracks[track]);
        }
        let mut pending = self.pending.iter().filter(|item| item.event.track == track);
        for event in events {
            let (controller, value) = match event.kind {
                MidiEventKind::ControlChange { controller, value } => {
                    (controller, f32::from(value) / 127.0)
                }
                MidiEventKind::ChannelPressure { value } => (129, f32::from(value) / 127.0),
                MidiEventKind::PitchBend { value } => (128, (f32::from(value) - 8192.0) / 8192.0),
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

impl Renderer {
    /// Opt into post-effect MIDI readback before moving the renderer into a callback.
    pub fn observe_sounding_notes(&mut self) -> Result<Option<Arc<SoundingNotes>>, RenderError> {
        let Some(midi) = &mut self.midi else {
            return Ok(None);
        };
        let live = &mut midi.live;
        if let Some(observer) = &live.sounding {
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
        state.resize_with(tracks, SoundingTrack::default);
        shared.resize_with(tracks, Default::default);
        let shared = Arc::new(SoundingNotes { tracks: shared });
        live.sounding = Some(SoundingObserver {
            state,
            shared: Arc::clone(&shared),
        });
        Ok(Some(shared))
    }

    pub fn sounding_notes(&self, track: usize) -> Option<[u64; 2]> {
        self.midi
            .as_ref()?
            .live
            .sounding
            .as_ref()?
            .shared
            .get(track)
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
                || !matches!(
                    self.tracks.get(event.track),
                    Some(TrackSource::Instrument(_))
                )
        }) {
            return Err(LiveMidiError::Destination);
        }
        let live = &mut self.midi.as_mut().ok_or(LiveMidiError::Destination)?.live;
        if events.len() > LIVE_MIDI_CAPACITY - live.pending.len() {
            return Err(LiveMidiError::Full);
        }
        live.pending.extend_from_slice(events);
        live.engaged = true;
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

    pub fn has_live_preview(&self) -> bool {
        self.midi.as_ref().is_some_and(|midi| midi.live.engaged)
    }

    /// Process live voices and the existing mixer while keeping the arrangement playhead still.
    /// Cue, when supplied, must have the Main buffer length.
    pub fn process_live_preview(&mut self, main: &mut [Frame], cue: Option<&mut [Frame]>) {
        if !self.has_live_preview() || cue.as_ref().is_some_and(|cue| cue.len() != main.len()) {
            main.fill([0.0; 2]);
            if let Some(cue) = cue {
                cue.fill([0.0; 2]);
            }
            return;
        }
        let transport_frame = self.position;
        self.position = self
            .midi
            .as_ref()
            .and_then(|midi| midi.live.preview_frame)
            .unwrap_or(transport_frame);
        self.process_block(main, cue, (|_, _, _| {}, |_, _, _| {}), true);
        let render_frame = self.position;
        self.position = transport_frame;
        if let Some(midi) = &mut self.midi {
            midi.live.preview_frame = Some(render_frame);
        }
    }
}
