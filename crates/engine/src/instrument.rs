// SPDX-License-Identifier: AGPL-3.0-only
// Instrument bypass transition follows Nota DAW ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{num::NonZeroUsize, ops::Range, sync::Arc};

use ndms_clip::Clip;
use ndms_midi::{
    Handover, MAX_SEGMENT_FRAMES, MidiEvent, MidiEventKind, MidiPlayer, MidiTimeline,
    SessionAudioSegment, SessionAudioSource, SessionClock, SessionMeter, TrackLanes,
    insert_in_order,
};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiCall};
use ndms_mixer::Automation;
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

use crate::{
    Frame, InstrumentKeys, Jump, LIVE_MIDI_CAPACITY, MIX_FRAMES, RenderError, TrackSource,
    host_call::HostCall,
    instrument_automation::{AutomationClock, InstrumentAutomation},
    live_midi::LiveMidi,
    midi_automation::Sampling,
    rack::{TrackInstrument, TrackMidi},
    session_playback::{SceneError, SessionTransition, scene_error},
    track_cell::TrackCell,
};

const PLAYER_EVENTS: usize = 16_384;
// Two releases for each channel. One callback can also roll back a controller lane and stage three.
const PREVIEW_RELEASE_EVENTS_PER_TRACK: usize = 2 * 16 + 4;
pub(crate) const MAX_MIDI_SOURCES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Schedule {
    Indexed,
    Chase,
    Session,
}

#[derive(Clone, Copy)]
pub(crate) struct ClockPoint {
    pub offset: usize,
    pub beat: f64,
    pub bpm: f64,
    pub meter: Option<SessionMeter>,
}

pub(crate) struct PlayedInstrument {
    pub instrument: TrackInstrument,
    pub chain: TrackMidi,
    pub(crate) wire: SourceWire,
    pub(crate) loading_midi: Option<LoadingMidi>,
    pub dynamic_clock: bool,
    pub bypassed: bool,
    rack_track_panic: bool,
    bypass_fade: Option<Range<usize>>,
    pub(crate) automation: InstrumentAutomation,
    clip_volume: Vec<ClipVolume>,
    rack_parts: Vec<RackPartTap>,
    part_frames: usize,
    /// Where Nota would end the current render segment.
    /// Nota's current render segment.
    pub(crate) segment: HostCall,
    /// The first event after the prepared ones, where Nota would call a rack again.
    next_event: u64,
    /// The look-ahead worker already played the timeline up to this frame.
    pub(crate) played_until: u64,
    /// End the notes the worker started beyond a source change.
    pub(crate) release_ahead: bool,
    /// The strip was silent from this frame to the playhead.
    pub(crate) missed_from: Option<u64>,
}

pub(crate) struct ClipVolume {
    start_beat: f64,
    frames: Range<u64>,
    curve: Automation,
}

impl ClipVolume {
    pub(crate) fn new(
        start_beat: f64,
        length: f64,
        tempo: &TempoMap,
        rate: f64,
        curve: Automation,
    ) -> Self {
        Self {
            start_beat,
            frames: tempo.sample_at(start_beat, rate).ceil() as u64
                ..tempo.sample_at(start_beat + length, rate).ceil() as u64,
            curve,
        }
    }

    fn apply(&self, output: &mut [Frame], start: u64, tempo: &TempoMap, rate: f64) {
        let from = self
            .frames
            .start
            .saturating_sub(start)
            .min(output.len() as u64) as usize;
        let to = self
            .frames
            .end
            .saturating_sub(start)
            .min(output.len() as u64) as usize;
        for (offset, frame) in output[from..to].iter_mut().enumerate() {
            let beat = tempo.beat_at_sample((start + (from + offset) as u64) as f64, rate);
            let gain = self.curve.value_at(beat - self.start_beat).clamp(0.0, 1.0);
            frame[0] *= gain;
            frame[1] *= gain;
        }
    }
}

struct RackPartTap {
    part: usize,
    frames: Vec<Frame>,
    pre: Vec<Frame>,
}

impl PlayedInstrument {
    pub(crate) fn swap_clip_volume(&mut self, volume: &mut Vec<ClipVolume>) {
        std::mem::swap(&mut self.clip_volume, volume);
    }

    pub(crate) fn new(
        instrument: TrackInstrument,
        chain: TrackMidi,
        dynamic_clock: bool,
        bypassed: bool,
        automation: InstrumentAutomation,
        clip_volume: Vec<ClipVolume>,
    ) -> Result<Self, RenderError> {
        let rack_track_panic =
            matches!(&instrument, TrackInstrument::Rack(rack, _) if rack.is_builtin());
        Ok(Self {
            instrument,
            chain,
            wire: SourceWire::new()?,
            loading_midi: None,
            dynamic_clock,
            bypassed,
            rack_track_panic,
            bypass_fade: None,
            automation,
            clip_volume,
            rack_parts: Vec::new(),
            part_frames: 0,
            segment: HostCall::default(),
            next_event: u64::MAX,
            played_until: 0,
            release_ahead: false,
            missed_from: None,
        })
    }

    /// Carry the sounding instrument over, then drop what only the old lanes had set.
    pub(crate) fn continue_unchanged(&mut self, previous: &mut Self) -> bool {
        if !self.instrument.continue_unchanged(&mut previous.instrument) {
            return false;
        }
        self.automation
            .release_effects_from(&previous.automation, &mut self.instrument);
        true
    }

    /// Whether the track's own notes and parameters fix its sound. MIDI effects
    /// hold keys and delayed events that a later route change needs as they are.
    pub(crate) fn renders_ahead(&self) -> bool {
        self.instrument.is_native()
            && !self.instrument.renders_on_audio_thread()
            && self.chain.is_empty()
            && self.loading_midi.is_none()
            && self.rack_parts.is_empty()
            && !self.automation.active()
            && !self.dynamic_clock
    }

    pub(crate) fn has_bypass_fade(&self) -> bool {
        self.bypass_fade.is_some()
    }

    pub(crate) fn fade_from(&mut self, previous: &mut Self) {
        std::mem::swap(&mut self.instrument, &mut previous.instrument);
        std::mem::swap(&mut self.rack_track_panic, &mut previous.rack_track_panic);
        self.continue_played_from(previous);
        self.bypass_fade = Some(0..0);
    }

    pub(crate) fn begin_bypass_fade(&mut self, frames: usize) {
        if let Some(fade) = &mut self.bypass_fade
            && fade.end == 0
        {
            fade.end = frames;
        }
    }

    pub(crate) fn enable_part_tap(&mut self, part: usize) -> Result<(), RenderError> {
        self.instrument.enable_part_tap(part)?;
        if self.instrument.rack(None).is_some()
            && !self.rack_parts.iter().any(|tap| tap.part == part)
        {
            let mut frames = allocated(MIX_FRAMES)?;
            frames.resize(MIX_FRAMES, [0.0; 2]);
            let mut pre = allocated(MIX_FRAMES)?;
            pre.resize(MIX_FRAMES, [0.0; 2]);
            self.rack_parts.push(RackPartTap { part, frames, pre });
        }
        Ok(())
    }

    pub(crate) fn key_part_output(&self, part: usize, pre: bool) -> Option<&[Frame]> {
        if let Some(tap) = self.rack_parts.iter().find(|tap| tap.part == part) {
            let buffer = if pre { &tap.pre } else { &tap.frames };
            return Some(&buffer[..self.part_frames]);
        }
        self.instrument.part_output(part, pre)
    }

    fn begin_part_block(&mut self) {
        self.part_frames = 0;
        self.instrument.begin_part_block();
    }

    fn process_range(
        &mut self,
        (frames, keys): (&mut [Frame], InstrumentKeys<'_>),
        events: &[MidiEvent],
        rate: f64,
        start: u64,
        beat: f64,
        bpm: f64,
    ) {
        self.instrument
            .process((frames, keys), events, rate, start, beat, bpm);
        if self.rack_parts.is_empty() {
            return;
        }
        let end = (self.part_frames + frames.len()).min(MIX_FRAMES);
        for tap in &mut self.rack_parts {
            for (buffer, pre) in [(&mut tap.frames, false), (&mut tap.pre, true)] {
                let destination = &mut buffer[self.part_frames..end];
                let source = self
                    .instrument
                    .rack(None)
                    .and_then(|rack| rack.part_output(tap.part, pre))
                    .unwrap_or_default();
                let count = destination.len().min(source.len());
                destination[..count].copy_from_slice(&source[..count]);
                destination[count..].fill([0.0; 2]);
            }
        }
        self.part_frames = end;
    }

    pub fn custom_faulted(&self) -> bool {
        self.instrument.custom_faulted() || self.chain.custom_faulted()
    }

    /// End every voice at once, as `allNotesOff` does in Nota's instruments.
    pub(crate) fn release_voices(&mut self, (track, rate): (usize, f64), frame: u64) {
        let event = MidiEvent {
            track,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::AllNotesOff,
        };
        self.instrument.process(
            (&mut [], InstrumentKeys::default()),
            &[event],
            rate,
            frame,
            0.0,
            120.0,
        );
    }

    /// Move the notes and MIDI effects that went into a rack, or came out of one. Returns false
    /// when the notes on their way through them are not known.
    pub(crate) fn continue_regrouped_midi(
        &mut self,
        old: &mut Self,
        regroup: crate::continuity::MidiRegroup,
    ) -> bool {
        let crate::continuity::MidiRegroup {
            first,
            count,
            grouped,
            with_instrument,
        } = regroup;
        if !grouped {
            let chain = if with_instrument {
                match &mut old.instrument {
                    TrackInstrument::Rack(rack, _) => rack.grouped_midi_chain_mut(),
                    _ => return false,
                }
            } else {
                None
            };
            let removed = usize::from(!with_instrument);
            self.chain
                .continue_ungrouped(&mut old.chain, (first, count, removed), chain);
            return true;
        }
        if !with_instrument {
            if !(self.chain).seed_grouped_midi_rack(&old.chain, first, count) {
                return false;
            }
            self.chain
                .continue_grouped(&mut old.chain, first, count, 1, None);
            return true;
        }
        let TrackInstrument::Rack(rack, _) = &mut self.instrument else {
            return false;
        };
        let Some(held) = (old.chain.leaf_at(first))
            .and_then(|(chain, boundary)| chain.held_pitch_mask_at(boundary))
        else {
            return false;
        };
        rack.seed_grouped_midi_pitches(held);
        self.chain.continue_grouped(
            &mut old.chain,
            first,
            count,
            0,
            rack.grouped_midi_chain_mut(),
        );
        true
    }

    /// Take over what the continued instrument has played ahead of the playhead.
    pub(crate) fn continue_played_from(&mut self, previous: &Self) {
        self.played_until = previous.played_until;
        self.release_ahead |= previous.release_ahead;
        self.missed_from = previous.missed_from;
    }

    pub(crate) fn release_for_playback_seek(&mut self) {
        self.played_until = 0;
        self.release_ahead = false;
        self.missed_from = None;
        self.bypass_fade = None;
        self.chain.reset();
        self.wire.clear();
        if let Some(wire) = &mut self.loading_midi {
            wire.clear();
        }
        match &mut self.instrument {
            TrackInstrument::Leaf(device) => device.release_for_playback_seek(),
            TrackInstrument::Rack(rack, _) => rack.release_for_playback_seek(),
            other => other.reset(),
        }
    }

    pub fn reset(&mut self) {
        self.played_until = 0;
        self.release_ahead = false;
        self.missed_from = None;
        self.bypass_fade = None;
        self.chain.reset();
        self.wire.clear();
        if let Some(wire) = &mut self.loading_midi {
            wire.clear();
        }
        self.instrument.reset();
    }

    pub(crate) fn stop_keeping_effects(&mut self) {
        self.bypass_fade = None;
        self.chain.reset();
        self.wire.clear();
        if let Some(wire) = &mut self.loading_midi {
            wire.clear();
        }
        self.instrument.reset_voices_for_stop();
    }

    pub(crate) fn reset_at_loop_boundary(&mut self) {
        if let TrackInstrument::ExternalMidi(Some(output)) = &mut self.instrument {
            self.bypass_fade = None;
            self.chain.reset();
            self.wire.clear();
            output.flush_at_loop_boundary();
        } else {
            self.reset();
        }
    }

    /// Clock the MIDI effects in a rack's chains. They follow the song only while it plays.
    fn set_midi_call(&mut self, call: MidiCall, keys: InstrumentKeys<'_>) {
        if let TrackInstrument::Rack(rack, _) = &mut self.instrument {
            rack.set_midi_call((!keys.stopped).then_some(call));
        }
    }

    /// End rack gain ramps with the segment, at a macro edit or before the next event.
    fn set_rack_ramp(&mut self, ramp: usize, frame: u64, events: &[MidiEvent], offset: usize) {
        if let TrackInstrument::Rack(rack, _) = &mut self.instrument {
            let mut next = events.iter().map(|event| event.frame_offset as usize);
            let until = match next.find(|&next| next > offset) {
                Some(next) => next - offset,
                None => {
                    usize::try_from(self.next_event.saturating_sub(frame)).unwrap_or(usize::MAX)
                }
            };
            rack.set_ramp_frames(ramp.min(until));
        }
    }

    fn needs_render_spans(&self, keys: InstrumentKeys<'_>) -> bool {
        self.automation.active()
            || (keys.offline && matches!(self.instrument, TrackInstrument::Rack(..)))
    }

    fn render_automated(
        &mut self,
        clock: AutomationClock<'_>,
        rate: f64,
        start: u64,
        (frames, keys): (&mut [Frame], InstrumentKeys<'_>),
        mut events: &mut [MidiEvent],
    ) {
        let mut offset = 0;
        while offset < frames.len() {
            let frame = start.saturating_add(offset as u64);
            let beat = clock.beat(frame);
            let mut span = if self.dynamic_clock {
                1
            } else {
                frames.len() - offset
            };
            let call = clock.call(self.segment, frame, span);
            let ramp = self.automation.apply(
                &mut self.instrument,
                clock,
                keys.parked,
                (frame, beat),
                call.left(frame),
                &mut span,
            );
            let (beat, bpm) = clock.at(call, frame);
            self.set_rack_ramp(ramp, frame, events, offset);
            self.set_midi_call(clock.midi_call(call), keys);
            if keys.offline
                && let TrackInstrument::Rack(rack, _) = &mut self.instrument
            {
                rack.prepare_offline_inserts(&mut span);
            }
            let end = offset + span;
            let count = events.partition_point(|event| (event.frame_offset as usize) < end);
            self.automation.fill_aurora_bends(
                &mut self.instrument,
                clock,
                keys.parked,
                frame,
                span,
                count != 0,
            );
            let (current, remaining) = events.split_at_mut(count);
            for event in current.iter_mut() {
                event.frame_offset -= offset as u32;
            }
            self.process_range(
                (&mut frames[offset..end], keys.span(offset, end)),
                current,
                rate,
                frame,
                beat,
                bpm,
            );
            for event in current {
                event.frame_offset += offset as u32;
            }
            events = remaining;
            offset = end;
        }
    }

    fn render(
        &mut self,
        tempo: &TempoMap,
        rate: f64,
        start: u64,
        (frames, keys): (&mut [Frame], InstrumentKeys<'_>),
        events: &mut [MidiEvent],
    ) {
        if self.needs_render_spans(keys) {
            self.render_automated(
                AutomationClock::Song { tempo, rate },
                rate,
                start,
                (frames, keys),
                events,
            );
            return;
        }
        let song = AutomationClock::Song { tempo, rate };
        if !self.dynamic_clock {
            // A tempo change inside this span starts another call.
            let mut offset = 0;
            let mut events = events;
            while offset < frames.len() {
                let frame = start.saturating_add(offset as u64);
                let call = song.call(self.segment, frame, 1);
                let end = frames.len().min(offset.saturating_add(call.left(frame)));
                let (beat, bpm) = song.at(call, frame);
                self.set_rack_ramp(call.left(frame), frame, events, offset);
                self.set_midi_call(song.midi_call(call), keys);
                let count = events.partition_point(|event| (event.frame_offset as usize) < end);
                let (current, remaining) = events.split_at_mut(count);
                for event in current.iter_mut() {
                    event.frame_offset -= offset as u32;
                }
                self.process_range(
                    (&mut frames[offset..end], keys.span(offset, end)),
                    current,
                    rate,
                    frame,
                    beat,
                    bpm,
                );
                for event in current {
                    event.frame_offset += offset as u32;
                }
                events = remaining;
                offset = end;
            }
            return;
        }
        let clock = |frame| {
            let beat = tempo.beat_at_sample(frame as f64, rate);
            (beat, tempo.clock_bpm(beat))
        };
        let mut cursor = 0;
        for (offset, frame) in frames.iter_mut().enumerate() {
            let first = cursor;
            while cursor < events.len() && events[cursor].frame_offset == offset as u32 {
                events[cursor].frame_offset = 0;
                cursor += 1;
            }
            let start = start.saturating_add(offset as u64);
            let (beat, bpm) = clock(start);
            let ramp = song.call(self.segment, start, 1).left(start);
            self.set_rack_ramp(ramp, start, &events[cursor..], offset);
            self.process_range(
                (std::slice::from_mut(frame), keys.span(offset, offset + 1)),
                &events[first..cursor],
                rate,
                start,
                beat,
                bpm,
            );
        }
    }
}

pub(crate) struct SessionClip {
    pub scene: usize,
    pub clip: Clip,
}

#[path = "midi_routes.rs"]
mod midi_routes;
pub(crate) mod offline;
use midi_routes::MidiRoutes;
pub(crate) use midi_routes::SourceWire;
use ndms_racks::{LoadingMidi, MAX_LOADING_REPLAY_EVENTS};

#[derive(Clone, Copy)]
pub struct RoutedMidiEvent {
    pub frame: u64,
    pub wrap: usize,
    // Source wire for notes and expression, destination for effective controllers.
    destination: Option<NonZeroUsize>,
    pub event: MidiEvent,
}

impl RoutedMidiEvent {
    fn new(frame: u64, wrap: usize, destination: Option<usize>, event: MidiEvent) -> Self {
        Self {
            frame,
            wrap,
            destination: destination.and_then(|index| NonZeroUsize::new(index + 1)),
            event,
        }
    }

    pub fn destination(&self) -> Option<usize> {
        self.destination.map(|index| index.get() - 1)
    }
}

const _: () = {
    use std::mem::size_of;

    assert!(size_of::<RoutedMidiEvent>() == size_of::<(u64, Option<usize>, MidiEvent)>());
};

#[derive(Default)]
pub struct RoutedMidiCapture {
    pub events: Vec<RoutedMidiEvent>,
    /// `(wrap, frame, track)` for each source whose Session slot changed during the capture.
    pub slot_resets: Vec<(usize, u64, usize)>,
    pub wraps: usize,
    /// Frames rendered since the events were last taken. Each event's offset counts from there.
    pub frames: u32,
    /// Whether a source's events were dropped. Only a capture of source wires drops any.
    pub lost: bool,
    /// Whether every clip started over. Notes and controllers it still holds are sent again.
    pub restarted: bool,
    source_wires: bool,
}

impl RoutedMidiCapture {
    pub fn enabled(&self) -> bool {
        self.events.capacity() != 0
    }

    pub(crate) fn reserve(&mut self, capacity: usize) -> Result<(), RenderError> {
        self.events
            .try_reserve_exact(capacity)
            .map_err(|_| RenderError::MidiCapacity)?;
        self.slot_resets
            .try_reserve_exact(PLAYER_EVENTS)
            .map_err(|_| RenderError::MidiCapacity)?;
        Ok(())
    }

    pub(crate) fn follow_source_wires(&mut self) {
        self.source_wires = true;
    }

    /// Forget what was taken and keep the reserved buffer.
    pub fn clear(&mut self) {
        self.events.clear();
        self.slot_resets.clear();
        self.wraps = 0;
        self.frames = 0;
        self.lost = false;
    }

    fn push_slot_reset(&mut self, start: u64, frame_offset: u32, track: usize) -> bool {
        let frame = start.saturating_add(u64::from(frame_offset));
        let mut kept = push_bounded(&mut self.slot_resets, (self.wraps, frame, track));
        if self.source_wires {
            let event = MidiEvent {
                frame_offset,
                track,
                role: 0,
                channel: 0,
                kind: MidiEventKind::AllNotesOff,
            };
            kept &= self.push(start, None, event);
        } else {
            self.lost |= !kept;
        }
        kept || self.source_wires
    }

    /// Whether a source's own wire carries this event into the capture.
    fn takes(&self, kind: MidiEventKind) -> bool {
        matches!(
            kind,
            MidiEventKind::NoteOn { .. }
                | MidiEventKind::NoteOff { .. }
                | MidiEventKind::Expression { .. }
                | MidiEventKind::AllNotesOff
        ) || self.source_wires
            && matches!(
                kind.with_normalized_controller(),
                MidiEventKind::Controller { .. }
            )
    }

    fn push(&mut self, start: u64, destination: Option<usize>, event: MidiEvent) -> bool {
        let captured = RoutedMidiEvent::new(
            start + u64::from(event.frame_offset),
            self.wraps,
            destination,
            MidiEvent {
                frame_offset: self.frames.saturating_add(event.frame_offset),
                ..event
            },
        );
        let kept = push_bounded(&mut self.events, captured);
        self.lost |= !kept;
        kept || self.source_wires
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seam {
    None,
    Loop,
    Edited,
}

pub(crate) struct MidiRender {
    // Shared with the look-ahead worker while it holds a track.
    pub timeline: Arc<MidiTimeline>,
    pub player: MidiPlayer,
    mode: Schedule,
    preview_capacity: bool,
    /// A preview phrase can leave instruments at rest while the clock still advances.
    pub(crate) instruments_idle: bool,
    preview_releases: Vec<MidiEvent>,
    dispatched_stops: bool,
    loop_releases: Option<Vec<MidiEvent>>,
    seam: Seam,
    ordered: Vec<(usize, MidiEvent)>,
    clocks: Vec<ClockPoint>,
    captured_clocks: Vec<(u64, ClockPoint)>,
    capture_end: u64,
    transitions: Vec<SessionTransition>,
    audio: Vec<(SessionAudioSegment, f32)>,
    articulation_enabled: Vec<bool>,
    scratch: MidiScratch,
    pub(crate) live: LiveMidi,
    routes: Option<MidiRoutes>,
    // Whether this block records routed MIDI.
    capturing: bool,
    pub(crate) routed_capture: TrackCell<RoutedMidiCapture>,
    lanes: Vec<TrackCell<TrackLanes>>,
    segments: Segments,
}

/// Event buffers for one track at a time. Every rendering thread has its own.
#[derive(Default)]
pub(crate) struct MidiScratch {
    input: Vec<MidiEvent>,
    output: Vec<MidiEvent>,
    intermediate: Vec<MidiEvent>,
    merged: Vec<MidiEvent>,
    /// Where the calls around the frames being prepared begin.
    calls: Vec<u64>,
}

impl MidiScratch {
    fn new(
        input: usize,
        output: usize,
        intermediate: usize,
        merged: usize,
        calls: usize,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            input: allocated(input)?,
            output: allocated(output)?,
            intermediate: allocated(intermediate)?,
            merged: allocated(merged)?,
            calls: allocated(calls)?,
        })
    }

    /// Buffers of the same size for another thread.
    pub fn another(&self) -> Result<Self, RenderError> {
        Self::new(
            self.input.capacity(),
            self.output.capacity(),
            self.intermediate.capacity(),
            self.merged.capacity(),
            self.calls.capacity(),
        )
    }
}

/// Where the calls Nota renders in one piece begin. It reads controller lanes and moving note
/// expression there.
#[derive(Default)]
struct Segments {
    /// The beginning of the call that the last rendered frame lies in.
    current: u64,
    /// The next beginning, or none if the next rendered frame is one.
    next: Option<u64>,
    end: u64,
}

impl Segments {
    fn after(&self, frame: u64, tempo: &TempoMap, rate: f64) -> u64 {
        let longest = frame.saturating_add(MAX_SEGMENT_FRAMES);
        let call = HostCall {
            start: frame,
            end: self.end.min(longest),
        };
        call.around(Some((tempo, rate)), frame, 1).end
    }

    /// List the call under way at `start` and those that begin before `end`.
    fn list(&self, start: u64, end: u64, tempo: &TempoMap, rate: f64, calls: &mut Vec<u64>) {
        calls.clear();
        calls.push(self.current);
        let mut next = self.next;
        while let Some(frame) = next.filter(|&frame| frame < end) {
            if frame <= start {
                calls.clear();
            }
            if !push_bounded(calls, frame) {
                break;
            }
            next = Some(self.after(frame, tempo, rate));
        }
    }
}

pub(crate) fn input_capacity(
    timeline: &MidiTimeline,
    loop_releases: Option<&[MidiEvent]>,
    extra_lanes: usize,
) -> Result<usize, RenderError> {
    let seam_capacity = loop_releases
        .unwrap_or_default()
        .chunk_by(|left, right| left.track == right.track)
        .map(<[_]>::len)
        .max()
        .unwrap_or(0);
    timeline
        .arrangement_max_track_events(MIX_FRAMES as u32 + 1)
        .max(PLAYER_EVENTS)
        // The first block after attaching can also carry the loading MIDI snapshot.
        .checked_add(
            // A live retrigger can also close its previous voice.
            2 * LIVE_MIDI_CAPACITY
                + MAX_LOADING_REPLAY_EVENTS
                + seam_capacity.max(PREVIEW_RELEASE_EVENTS_PER_TRACK)
                + timeline.max_lane_events(MIX_FRAMES as u32, extra_lanes)
                + timeline.max_moves(MIX_FRAMES as u32),
        )
        .ok_or(RenderError::MidiCapacity)
}

impl MidiRender {
    pub fn new(
        timeline: MidiTimeline,
        effects: bool,
        staged: bool,
        audio: bool,
        tracks: &[TrackSource],
        (sources, loop_releases): (Vec<Vec<usize>>, Option<Vec<MidiEvent>>),
        key_sources: impl Iterator<Item = usize>,
    ) -> Result<Self, RenderError> {
        let input = input_capacity(&timeline, loop_releases.as_deref(), 1)?;
        let preview_capacity = timeline.fits_arrangement_chase(
            MIX_FRAMES as u32 + 2,
            loop_releases.as_ref().map_or(0, Vec::len),
        );
        let player = if audio {
            timeline.new_player_with_audio()
        } else {
            timeline.new_player()
        };
        let output = if effects {
            input
                .checked_add(MAX_BLOCK_NOTES + 1)
                .ok_or(RenderError::MidiCapacity)?
        } else {
            0
        };
        let routes = MidiRoutes::new(sources, input.max(output), key_sources)?;
        Ok(Self {
            timeline: Arc::new(timeline),
            player,
            mode: Schedule::Indexed,
            preview_capacity,
            instruments_idle: false,
            preview_releases: allocated(
                tracks
                    .len()
                    .saturating_mul(PREVIEW_RELEASE_EVENTS_PER_TRACK)
                    .max(if loop_releases.is_some() {
                        PLAYER_EVENTS
                    } else {
                        0
                    }),
            )?,
            dispatched_stops: false,
            loop_releases,
            seam: Seam::None,
            ordered: allocated(PLAYER_EVENTS)?,
            clocks: allocated(MIX_FRAMES)?,
            captured_clocks: Vec::new(),
            capture_end: 0,
            transitions: allocated(PLAYER_EVENTS)?,
            audio: allocated(if audio { PLAYER_EVENTS } else { 0 })?,
            articulation_enabled: vec![true; tracks.len()],
            scratch: MidiScratch::new(
                input,
                output,
                if staged { output } else { 0 },
                routes.as_ref().map_or(0, MidiRoutes::merged_capacity),
                MIX_FRAMES + 1,
            )?,
            live: LiveMidi::new(tracks)?,
            routes,
            capturing: false,
            routed_capture: TrackCell::new(RoutedMidiCapture::default()),
            lanes: (0..tracks.len())
                .map(|_| TrackCell::new(TrackLanes::default()))
                .collect(),
            segments: Segments::default(),
        })
    }

    /// Render up to `end` as one call of Nota's, or as the rest of the call already begun.
    pub(crate) fn begin_segment(&mut self, start: u64, end: u64) {
        self.segments.end = end;
        self.segments.next.get_or_insert(start);
    }

    /// Pass the call beginnings before `end`, once every track has rendered up to it.
    pub(crate) fn finish_segments(&mut self, end: u64, tempo: &TempoMap, rate: f64) {
        while let Some(frame) = self.segments.next.filter(|&frame| frame < end) {
            self.segments.current = frame;
            self.segments.next = Some(self.segments.after(frame, tempo, rate));
        }
    }

    /// The host calls again, or the playhead moved: the next frame begins a call.
    pub(crate) fn restart_segments(&mut self) {
        self.segments.next = None;
    }

    /// The instruments let go of their controllers, so every lane has to send its value again.
    pub(crate) fn forget_lanes(&mut self) {
        for lane in &mut self.lanes {
            lane.get_mut().forget();
        }
        self.restart_segments();
    }

    fn beat_at(&self, start: u64, frame: u64, tempo: &TempoMap, rate: f64) -> f64 {
        let offset = (frame - start) as usize;
        let point = self.clocks().iter().rfind(|point| point.offset <= offset);
        match point.filter(|_| !tempo.has_tempo_lane()) {
            Some(point) => point.beat + (offset - point.offset) as f64 * point.bpm / (60.0 * rate),
            None => tempo.beat_at_sample(frame as f64, rate),
        }
    }

    /// Add the values of the track's controller lanes at each call that begins in these frames.
    ///
    /// # Safety
    /// The caller must render `track` alone.
    unsafe fn send_lanes(
        &self,
        calls: &[u64],
        input: &mut Vec<MidiEvent>,
        track: usize,
        start: u64,
        tempo: &TempoMap,
        rate: f64,
    ) -> bool {
        // SAFETY: guaranteed by the caller.
        let lane = unsafe { self.lanes[track].write() };
        for &frame in calls {
            if frame >= start {
                let at = (
                    (frame - start) as u32,
                    self.beat_at(start, frame, tempo, rate),
                );
                if !lane.send(&self.timeline, track, at, input) {
                    return false;
                }
            }
        }
        true
    }

    /// A renderer for the same tracks on the look-ahead worker, which borrows the
    /// timeline together with a track.
    pub(crate) fn ahead(&self, tempo: &TempoMap, rate: f64) -> Result<Self, RenderError> {
        let empty = MidiTimeline::prepare(&ProjectDocument::new(), tempo, rate)?;
        let tracks: Vec<_> = (0..self.articulation_enabled.len())
            .map(|_| TrackSource::Silent)
            .collect();
        let none = std::iter::empty();
        let mut midi = Self::new(
            empty,
            false,
            false,
            false,
            &tracks,
            (Vec::new(), None),
            none,
        )?;
        midi.scratch = self.another_scratch()?;
        Ok(midi)
    }

    /// Whether nothing but the prepared timeline plays the track.
    pub(crate) fn follows_timeline(&self, track: usize) -> bool {
        self.seam == Seam::None
            && self.preview_releases.is_empty()
            && !self.live.plays(track)
            && (self.mode == Schedule::Indexed
                || self.mode == Schedule::Session
                    && self.player.follows_arrangement(track)
                    && !self.leads_clock())
    }

    /// Whether Session took the track, or its tempo, from the prepared timeline in
    /// this block. True when the track's Arrangement notes also end.
    pub(crate) fn left_timeline(&self, track: usize) -> Option<bool> {
        if self.mode != Schedule::Session {
            None
        } else if !self.player.arrangement_source(track) {
            Some(true)
        } else {
            self.leads_clock().then_some(false)
        }
    }

    /// Whether the applied scene sets the tempo or the signature.
    fn leads_clock(&self) -> bool {
        self.player.scene_bpm_override().is_some() || self.player.scene_meter().is_some()
    }

    pub(crate) fn articulation_enabled(&self, track: usize) -> bool {
        self.articulation_enabled[track]
    }

    pub(crate) fn set_articulation_enabled(&mut self, track: usize, enabled: bool) {
        self.articulation_enabled[track] = enabled;
    }

    /// Another thread's buffers for rendering tracks of this schedule.
    pub(crate) fn another_scratch(&self) -> Result<MidiScratch, RenderError> {
        self.scratch.another()
    }

    /// Move the caller's buffers out for one block. Return them afterwards.
    pub(crate) fn take_scratch(&mut self) -> MidiScratch {
        std::mem::take(&mut self.scratch)
    }

    pub(crate) fn return_scratch(&mut self, scratch: MidiScratch) {
        self.scratch = scratch;
    }

    pub(crate) fn captures_routes(&self) -> bool {
        self.capturing
    }

    pub(crate) fn is_receiver(&self, track: usize) -> bool {
        self.routes
            .as_ref()
            .is_some_and(|routes| routes.is_receiver(track))
    }

    pub(crate) fn can_swap_preview(&self, prepared: &crate::midi_preview::MidiSchedule) -> bool {
        !prepared.preview
            || self.preview_capacity && prepared.input_events <= self.scratch.input.capacity()
    }

    pub(crate) fn reconcile_arrangement(
        &mut self,
        timeline: &mut Arc<MidiTimeline>,
        player: &mut MidiPlayer,
        handover: Handover,
        (track_after, starts): (impl Fn(usize) -> Option<usize>, impl Fn(usize) -> bool),
    ) -> bool {
        if self.seam != Seam::None && self.mode != Schedule::Session {
            return self.keep_seam_releases();
        }
        let Some(timeline) = Arc::get_mut(timeline) else {
            return false;
        };
        // Held switches keep the player in charge for some blocks after a seek.
        (self.mode == Schedule::Indexed
            || self.mode == Schedule::Chase && self.player.has_articulation_holds())
            && player.reconcile_arrangement(
                timeline,
                &mut self.player,
                &self.timeline,
                handover,
                MIX_FRAMES as u64,
                (track_after, starts),
            )
    }

    /// At the landing sample, the outgoing schedule still owns every release.
    /// A rollback and commit may both precede this sample.
    fn keep_seam_releases(&mut self) -> bool {
        if self.seam == Seam::Loop {
            let releases = self.loop_releases.as_deref().unwrap_or_default();
            if releases.len() > self.preview_releases.capacity().min(PLAYER_EVENTS) {
                return false;
            }
            self.preview_releases.clear();
            self.preview_releases.extend(
                releases
                    .iter()
                    .filter(|event| self.player.arrangement_source(event.track))
                    .map(|&event| self.timeline.playback_event(event)),
            );
            self.seam = Seam::Edited;
        }
        true
    }

    /// Clearing the last clip must still silence an isolated preview immediately.
    pub(crate) fn clears_last_note(&self, timeline: &MidiTimeline) -> bool {
        self.mode == Schedule::Indexed
            && self.seam == Seam::None
            && !timeline.has_arrangement_notes()
            && self.timeline.has_arrangement_notes()
            && !self.live.has_engaged_input()
    }

    /// Take over the schedule of a graph whose tracks, clips or notes were edited.
    pub(crate) fn continue_edit(
        &mut self,
        previous: &mut Self,
        map: &crate::GraphMap,
        handover: Handover,
    ) -> bool {
        let tracks = map.tracks();
        let (frame, phase) = handover.after;
        match previous.mode {
            // At a seam, the new pass has not started and the old one still owes its releases.
            Schedule::Session | Schedule::Chase if previous.seam != Seam::None => {
                return previous.keep_seam_releases()
                    && self.continue_player(previous, map, handover);
            }
            Schedule::Session => {
                return (!handover.retimed
                    || self.release_jumped_notes(previous, tracks, handover))
                    && self.continue_player(previous, map, handover);
            }
            // No block was rendered since the seek, so nothing sounds yet.
            Schedule::Chase if !previous.player.has_articulation_holds() => {
                self.player.seek_with_phase(frame, phase);
                self.mode = Schedule::Chase;
            }
            Schedule::Chase | Schedule::Indexed => {
                self.player.sync_arrangement_with_phase(frame, phase);
                if !previous.reconcile_arrangement(
                    &mut self.timeline,
                    &mut self.player,
                    handover,
                    (
                        |track| map.notes_after(track),
                        |track| !handover.retimed && map.starts_notes(track),
                    ),
                ) {
                    return false;
                }
                // A seek of the new graph asked for a chase.
                self.mode = Schedule::Indexed;
            }
        }
        self.seam = previous.seam;
        self.dispatched_stops = previous.dispatched_stops;
        self.take_releases(previous, tracks);
        true
    }

    /// End the notes of the Arrangement whose release a new tempo jumps over.
    fn release_jumped_notes(
        &mut self,
        previous: &mut Self,
        tracks: &crate::TrackMap,
        handover: Handover,
    ) -> bool {
        let releases = &mut previous.preview_releases;
        previous.player.release_jumped_notes(
            &previous.timeline,
            &mut self.player,
            &self.timeline,
            handover,
            |track| tracks.next(track),
            |event| push_bounded(releases, event),
        )
    }

    /// Start the sounding notes of a running Session track again.
    pub(crate) fn chase_session_track(&mut self, track: usize) {
        if self.mode == Schedule::Session {
            self.player.chase_track(track);
        }
    }

    /// Carry the last sent controller lane values over when the instrument plays on,
    /// dropping any lanes that were removed in the edit.
    pub(crate) fn continue_lanes(&mut self, previous: &mut Self, (track, from): (usize, usize)) {
        std::mem::swap(&mut self.lanes[track], &mut previous.lanes[from]);
        self.lanes[track]
            .get_mut()
            .drop_removed(&self.timeline, track);
    }

    fn take_releases(&mut self, previous: &mut Self, tracks: &crate::TrackMap) {
        std::mem::swap(&mut self.preview_releases, &mut previous.preview_releases);
        self.preview_releases.retain_mut(|event| {
            let next = tracks.next(event.track);
            next.map(|track| event.track = track).is_some()
        });
        let last = |event: &MidiEvent| event.kind == MidiEventKind::AllNotesOff;
        self.preview_releases
            .sort_unstable_by_key(|event| (event.track, event.channel, last(event)));
    }

    /// Move the owners of a track's routed notes and what its readers show.
    pub(crate) fn continue_notes(
        &mut self,
        previous: &mut Self,
        (track, from): (usize, usize),
        kept: bool,
    ) {
        if !kept {
            self.live
                .continue_input_observation_from(&mut previous.live, (track, from));
            return;
        }
        self.live
            .continue_observation_from(&mut previous.live, (track, from));
    }

    /// Whether a track also hears other tracks, and so keeps a book of its notes.
    pub(crate) fn owns_routed_notes(&self, track: usize) -> bool {
        (self.routes.as_ref()).is_some_and(|routes| routes.owns_notes(track))
    }

    /// Carry the notes that go over cables between tracks.
    pub(crate) fn continue_cables(
        &mut self,
        previous: &mut Self,
        tracks: &mut [crate::TrackSource],
        map: &crate::TrackMap,
        rate: f64,
        frame: u64,
    ) {
        for track in 0..tracks.len() {
            let Some(from) = map.previous(track) else {
                continue;
            };
            if !MidiRoutes::reconcile(
                self.routes.as_mut(),
                previous.routes.as_mut(),
                tracks,
                (track, from),
                |source| map.next(source),
            ) && let crate::TrackSource::Instrument(receiver) = &mut tracks[track]
            {
                // More notes than the buffers hold: end them all instead of leaving one on.
                receiver.wire.restores.clear();
                receiver.release_voices((track, rate), frame);
            }
        }
    }

    pub(crate) fn swap_preview(
        &mut self,
        prepared: &mut crate::midi_preview::MidiSchedule,
        frame: u64,
        phase: f64,
    ) -> bool {
        use std::mem::swap;
        if self.mode == Schedule::Session {
            return false;
        }
        let keep_voices = !self.clears_last_note(&prepared.timeline)
            && self.reconcile_arrangement(
                &mut prepared.timeline,
                &mut prepared.player,
                Handover::at(frame, phase),
                (Some, |_| true),
            );
        if !keep_voices && prepared.preview && self.live.has_pressed_keys() {
            return false;
        }
        if !keep_voices && self.preview_releases.is_empty() {
            self.timeline.release_events(|event| {
                self.preview_releases.push(event);
            });
        }
        swap(&mut self.timeline, &mut prepared.timeline);
        swap(&mut self.player, &mut prepared.player);
        swap(&mut self.loop_releases, &mut prepared.loop_releases);
        if keep_voices {
            if self.seam == Seam::Edited {
                self.player.clear_note_edit();
                self.player.sync_arrangement_with_phase(frame, phase);
                if self.mode == Schedule::Chase {
                    self.player.wrap_session_with_phase(frame, phase);
                }
            } else {
                self.mode = Schedule::Indexed;
            }
            return true;
        }
        self.live.reset(false);
        self.forget_lanes();
        if let Some(routes) = &mut self.routes {
            routes.reset(false);
        }
        self.player.clear_note_edit();
        self.player.seek_with_phase(frame, phase);
        self.mode = Schedule::Chase;
        self.dispatched_stops = false;
        self.seam = Seam::None;
        true
    }

    /// Exchange the controller lanes under the running notes, wherever they are played from.
    pub(crate) fn swap_controllers(
        &mut self,
        timeline: &mut Arc<MidiTimeline>,
        song_beat: f64,
    ) -> bool {
        let beat = if self.uses_player() {
            self.player.beat()
        } else {
            song_beat
        };
        let (Some(current), Some(incoming)) =
            (Arc::get_mut(&mut self.timeline), Arc::get_mut(timeline))
        else {
            return false;
        };
        let releases = &mut self.preview_releases;
        current.swap_controllers(incoming, beat, |event| {
            let start = releases.partition_point(|sent| sent.track < event.track);
            let end = releases.partition_point(|sent| sent.track <= event.track);
            if end - start < PREVIEW_RELEASE_EVENTS_PER_TRACK
                && releases.len() < releases.capacity()
            {
                releases.insert(end, event);
            }
        });
        for (track, lane) in self.lanes.iter_mut().enumerate() {
            lane.get_mut().drop_removed(&self.timeline, track);
        }
        true
    }

    pub(crate) fn start_session_only(&mut self, frame: u64) {
        self.player
            .sync_session_only_with_phase(frame, self.player.sample_phase());
        self.mode = Schedule::Session;
        self.dispatched_stops = false;
    }

    pub(crate) fn clocks(&self) -> &[ClockPoint] {
        if self.uses_player() {
            &self.clocks
        } else {
            &[]
        }
    }

    pub fn observe_clock(&mut self, start: u64, frames: usize) -> Result<(), RenderError> {
        self.captured_clocks.clear();
        self.captured_clocks
            .try_reserve_exact(frames)
            .map_err(RenderError::MidiAllocation)?;
        self.capture_end = start.saturating_add(frames as u64);
        Ok(())
    }

    pub fn observed_tempos(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.captured_clocks
            .iter()
            .map(|(_, point)| (point.beat, point.bpm))
    }

    pub fn observed_clock_at(
        &self,
        frame: u64,
        rate: f64,
        tempo: &TempoMap,
    ) -> Option<SessionClock> {
        if frame >= self.capture_end {
            return None;
        }
        let index = self
            .captured_clocks
            .partition_point(|&(at, _)| at <= frame)
            .checked_sub(1)?;
        let (at, clock) = self.captured_clocks[index];
        let beat = if tempo.has_tempo_lane() {
            tempo.beat_at_sample(frame as f64, rate)
        } else {
            clock.beat + (frame - at) as f64 * clock.bpm / (60.0 * rate)
        };
        Some(SessionClock {
            frame_offset: (frame - at) as u32,
            beat,
            bpm: clock.bpm,
            meter: clock.meter,
        })
    }

    pub fn uses_player(&self) -> bool {
        self.mode != Schedule::Indexed
    }

    pub(crate) fn has_routed_inputs(&self) -> bool {
        self.routes.as_ref().is_some_and(MidiRoutes::has_inputs)
    }

    pub(crate) fn feeds(&self, source: usize, accepts: impl Fn(usize) -> bool) -> bool {
        self.routes
            .as_ref()
            .is_some_and(|routes| routes.feeds(source, accepts))
    }

    pub(crate) fn has_routes(&self) -> bool {
        self.routes.is_some()
    }

    pub(crate) fn seek(&mut self, frame: u64, phase: f64, jump: Jump) {
        if jump != Jump::Parked {
            self.live.reset(jump == Jump::Stop);
        }
        self.forget_lanes();
        if let Some(routes) = &mut self.routes {
            routes.reset(matches!(jump, Jump::Rolling | Jump::Parked));
        }
        self.seek_schedule(frame, phase);
    }

    /// Move the scheduled notes and leave the live ones alone.
    pub(crate) fn seek_schedule(&mut self, frame: u64, phase: f64) {
        self.seam = Seam::None;
        self.preview_releases.clear();
        self.player.clear_note_edit();
        if frame == 0 && phase == 0.0 {
            self.player.sync_arrangement(frame);
            self.mode = Schedule::Indexed;
            self.dispatched_stops = false;
        } else {
            self.player.seek_with_phase(frame, phase);
            self.mode = Schedule::Chase;
        }
    }

    /// Report that a source starts over while others play their slots on.
    pub(crate) fn end_source(&mut self, frame: u64, track: usize) {
        if !self
            .routes
            .as_mut()
            .is_some_and(|routes| routes.wires().get(track).is_some_and(Option::is_some))
        {
            return;
        }
        let capture = self.routed_capture.get_mut();
        if capture.enabled() {
            let kind = MidiEventKind::AllNotesOff;
            let event = MidiEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel: 0,
                kind,
            };
            capture.push(frame, None, event);
        }
    }

    pub(crate) fn seek_session(&mut self, frame: u64, phase: f64) -> bool {
        if self.mode != Schedule::Session || !self.player.has_session_source() {
            return false;
        }
        self.player.seek_session_with_phase(frame, phase);
        self.forget_lanes();
        true
    }

    pub(crate) fn wrap_session(&mut self, landing: u64, phase: f64) -> bool {
        if self.mode != Schedule::Session || !self.player.has_session_source() {
            return false;
        }
        self.player.wrap_session_with_phase(landing, phase);
        self.seam = Seam::Loop;
        true
    }

    pub(crate) fn retain_midi_on_wrap(
        &mut self,
        landing: u64,
        phase: f64,
        previous_end: u64,
    ) -> bool {
        if self.loop_releases.is_none() {
            return false;
        }
        let indexed = self.mode == Schedule::Indexed;
        if indexed && landing == 0 && phase == 0.0 && !self.timeline.has_articulation_switches() {
            self.player.sync_arrangement(landing);
        } else {
            self.player.wrap_arrangement_with_phase(
                landing,
                phase,
                indexed.then_some(previous_end),
            );
            self.mode = Schedule::Chase;
        }
        self.seam = Seam::Loop;
        true
    }

    pub fn queue_scene(
        &mut self,
        frame: u64,
        scene: usize,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        let clock_running = arrangement_running || self.mode == Schedule::Session;
        self.ensure_clock(frame, arrangement_running);
        let scheduled = self
            .player
            .queue_scene_with_clock_running(&self.timeline, scene, clock_running)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(scheduled)
    }

    pub fn queue_slot(
        &mut self,
        frame: u64,
        track: usize,
        scene: usize,
        velocity: f32,
        arrangement_running: bool,
    ) -> Result<u64, SceneError> {
        self.ensure_clock(frame, arrangement_running);
        let scheduled = self
            .player
            .queue_slot_with_velocity(&self.timeline, track, scene, velocity)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(scheduled)
    }

    pub fn queue_empty_recording(
        &mut self,
        frame: u64,
        (track, scene): (usize, usize),
        immediate: bool,
        use_clip_quant: bool,
        arrangement_running: bool,
        seam: Option<u64>,
    ) -> Result<u64, SceneError> {
        self.ensure_clock(frame, arrangement_running);
        let scheduled = self
            .player
            .queue_recording_slot(&self.timeline, track, scene, immediate, use_clip_quant)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        // A song that wraps before the quantum starts every waiting slot at the seam.
        Ok(seam.map_or(scheduled, |seam| scheduled.min(seam)))
    }

    pub fn queue_slot_immediate(
        &mut self,
        frame: u64,
        track: usize,
        scene: usize,
    ) -> Result<u64, SceneError> {
        self.ensure_clock(frame, true);
        let at = self
            .player
            .queue_slot_immediate(&self.timeline, track, scene)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(at)
    }

    pub fn queue_slot_relaunch(
        &mut self,
        frame: u64,
        track: usize,
        scene: usize,
    ) -> Result<u64, SceneError> {
        self.ensure_clock(frame, true);
        let at = self
            .player
            .queue_slot_relaunch(&self.timeline, track, scene)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(at)
    }

    pub fn queue_landing_scene(
        &mut self,
        frame: u64,
        scene: usize,
        quantum: Option<f64>,
    ) -> Result<u64, SceneError> {
        self.ensure_clock(frame, true);
        let at = self
            .player
            .queue_landing_scene(&self.timeline, scene, quantum)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(at)
    }

    pub fn release_slot(&mut self, track: usize, scene: usize) -> Result<Option<u64>, SceneError> {
        if self.mode != Schedule::Session {
            return Ok(None);
        }
        self.player
            .release_slot(&self.timeline, track, scene)
            .map_err(scene_error)
    }

    pub fn stop_slot(&mut self, frame: u64, track: usize) -> Result<u64, SceneError> {
        self.ensure_clock(frame, true);
        let scheduled = self
            .player
            .stop_slot(&self.timeline, track)
            .map_err(scene_error)?;
        self.mode = Schedule::Session;
        Ok(scheduled)
    }

    pub fn stop_scene(&mut self, scene: usize) -> Result<Option<u64>, SceneError> {
        self.player
            .stop_scene(&self.timeline, scene)
            .map_err(scene_error)
    }

    pub fn stop_all_session(&mut self) -> Result<Option<u64>, SceneError> {
        self.player
            .stop_all_session(&self.timeline)
            .map_err(scene_error)
    }

    fn ensure_clock(&mut self, frame: u64, arrangement_running: bool) {
        if self.mode == Schedule::Session {
            return;
        }
        if !arrangement_running {
            self.player
                .sync_session_only_with_phase(frame, self.player.sample_phase());
        } else if self.mode == Schedule::Indexed {
            self.player
                .sync_arrangement_with_phase(frame, self.player.sample_phase());
        }
    }

    pub fn emit_stops(
        &mut self,
        frame: u64,
        tracks: usize,
        mut emit: impl FnMut(SessionTransition),
    ) {
        if self.dispatched_stops {
            return;
        }
        for track in 0..tracks {
            if let Some((scene, _)) = self.player.active_slot(&self.timeline, track) {
                emit(SessionTransition {
                    track,
                    scene,
                    frame,
                    started: false,
                    capture: None,
                });
            }
        }
        self.dispatched_stops = true;
    }

    pub fn active_slot(&self, track: usize) -> Option<usize> {
        if self.dispatched_stops {
            return None;
        }
        self.player
            .active_slot(&self.timeline, track)
            .map(|(scene, _)| scene)
    }

    pub(crate) fn active_slot_position(&self, track: usize) -> Option<f64> {
        if self.dispatched_stops {
            return None;
        }
        self.player.active_slot_position(&self.timeline, track)
    }

    pub(crate) fn active_slot_capture(
        &self,
        track: usize,
        frame: u64,
    ) -> Option<(usize, f64, f32)> {
        if self.dispatched_stops {
            return None;
        }
        self.player
            .active_slot_capture(&self.timeline, track, frame)
    }

    pub(crate) fn return_track_to_arrangement(
        &mut self,
        track: usize,
        report_change: bool,
    ) -> Result<Option<usize>, SceneError> {
        self.player
            .return_track_to_arrangement(&self.timeline, track, report_change)
            .map_err(scene_error)
    }

    pub fn schedule(
        &mut self,
        (start, frames): (u64, u32),
        tempo: &TempoMap,
        rate: f64,
        emit: &mut impl crate::SessionObserver,
    ) -> bool {
        if !self.uses_player() {
            return true;
        }
        let end = start.saturating_add(u64::from(frames));
        self.segments
            .list(start, end, tempo, rate, &mut self.scratch.calls);
        self.player.set_calls(&self.scratch.calls);
        let Self {
            timeline,
            player,
            ordered,
            clocks,
            captured_clocks,
            capture_end,
            dispatched_stops,
            transitions,
            audio,
            loop_releases,
            seam,
            routes,
            routed_capture,
            ..
        } = self;
        let routed_capture = routed_capture.get_mut();
        ordered.clear();
        clocks.clear();
        transitions.clear();
        audio.clear();
        let mut overflow = false;
        if *seam == Seam::Loop
            && let Some(releases) = loop_releases
        {
            for &event in releases
                .iter()
                .filter(|event| player.arrangement_source(event.track))
            {
                overflow |= !push_bounded(ordered, (ordered.len(), event));
            }
        }
        let mut transition_overflow = false;
        let mut audio_overflow = false;
        let mut bpm = player.bpm();
        let result = player.process_session_with_capture(
            timeline,
            frames,
            |event| {
                overflow |= !push_bounded(ordered, (ordered.len(), event));
            },
            |change, capture| {
                if change.started || change.frame_offset != 0 || !*dispatched_stops {
                    let frame = start.saturating_add(u64::from(change.frame_offset));
                    transition_overflow |= !push_bounded(
                        transitions,
                        SessionTransition {
                            track: change.track,
                            scene: change.scene,
                            frame,
                            started: change.started,
                            capture,
                        },
                    );
                    if routed_capture.enabled()
                        && routes
                            .as_ref()
                            .is_some_and(|routes| routes.feeds(change.track, |_| true))
                    {
                        transition_overflow |= !routed_capture.push_slot_reset(
                            start,
                            change.frame_offset,
                            change.track,
                        );
                    }
                }
            },
            |clock| {
                // There is at most one clock point per frame in a renderer block.
                clocks.push(ClockPoint {
                    offset: clock.frame_offset as usize,
                    beat: clock.beat,
                    bpm: clock.bpm,
                    meter: clock.meter,
                });
            },
            |segment, gain| audio_overflow |= !push_bounded(audio, (segment, gain)),
        );
        *dispatched_stops = false;
        ordered.sort_unstable_by_key(|(order, event)| (event.track, *order));
        audio.sort_unstable_by_key(|(segment, _)| (segment.track, segment.frame_offset));
        let valid = result.is_ok() && !overflow && !transition_overflow && !audio_overflow;
        if valid {
            if start < *capture_end {
                let count = (*capture_end - start).min(u64::from(frames)) as usize;
                let available = captured_clocks.capacity() - captured_clocks.len();
                captured_clocks.extend(
                    clocks
                        .iter()
                        .take_while(|point| point.offset < count)
                        .take(available)
                        .map(|point| (start.saturating_add(point.offset as u64), *point)),
                );
            }
            let mut slots = transitions.iter().copied().peekable();
            if player.scene_bpm_override().is_some() {
                for point in clocks.iter() {
                    if point.bpm == bpm {
                        continue;
                    }
                    let frame = start.saturating_add(point.offset as u64);
                    while let Some(change) = slots.next_if(|change| change.frame < frame) {
                        emit.transition(change);
                    }
                    emit.tempo(frame, point.beat, point.bpm);
                    bpm = point.bpm;
                }
            }
            for change in slots {
                emit.transition(change);
            }
        } else {
            player.return_to_arrangement();
            *dispatched_stops = true;
        }
        valid
    }

    pub(crate) fn chase_replacement_track(&mut self, track: usize, frame: u64, phase: f64) {
        if self.mode == Schedule::Indexed {
            self.player.sync_arrangement_with_phase(frame, phase);
            self.mode = Schedule::Chase;
        }
        self.player.chase_track(track);
    }

    pub(crate) fn continue_track_notes(&mut self, previous: &mut Self, track: usize) {
        self.continue_route_notes(previous, track);
        self.live
            .continue_observation_from(&mut previous.live, (track, track));
    }

    pub(crate) fn continue_replaced_track_notes(&mut self, previous: &mut Self, track: usize) {
        self.continue_route_notes(previous, track);
        self.live
            .continue_input_observation_from(&mut previous.live, (track, track));
    }

    fn continue_route_notes(&mut self, previous: &mut Self, track: usize) {
        if let (Some(next), Some(old)) = (&mut self.routes, &mut previous.routes) {
            next.continue_notes_from(old, track);
        }
    }

    pub(crate) fn continue_unchanged_schedule(&mut self, previous: &mut Self) {
        if previous.seam != Seam::Edited
            && let (Some(next), Some(old)) = (
                Arc::get_mut(&mut self.timeline),
                Arc::get_mut(&mut previous.timeline),
            )
        {
            self.player
                .inherit_note_edit(next, &mut previous.player, old);
        }
        if previous.uses_player() {
            self.continue_session_from(previous);
        } else {
            self.mode = Schedule::Indexed;
            std::mem::swap(&mut self.preview_releases, &mut previous.preview_releases);
            self.seam = previous.seam;
        }
        self.dispatched_stops = previous.dispatched_stops;
    }

    pub(crate) fn continue_session_tempo(
        &mut self,
        previous: &mut Self,
        position: (u64, f64),
    ) -> bool {
        if previous.mode != Schedule::Session
            || !previous.player.rebind_session_tempo(
                &previous.timeline,
                &self.timeline,
                &mut self.player,
                position,
            )
        {
            return false;
        }
        std::mem::swap(&mut self.player, &mut previous.player);
        self.mode = Schedule::Session;
        self.dispatched_stops = previous.dispatched_stops;
        self.seam = previous.seam;
        true
    }

    /// Take over the running player with its clock, slots, launches and held switches.
    fn continue_player(
        &mut self,
        previous: &mut Self,
        map: &crate::GraphMap,
        handover: Handover,
    ) -> bool {
        let tracks = map.tracks();
        let Some(timeline) = Arc::get_mut(&mut self.timeline) else {
            return false;
        };
        if !previous.player.rebind_session_tracks(
            &previous.timeline,
            timeline,
            &mut self.player,
            |track| tracks.previous(track),
            |scene| map.scene_after(scene),
        ) {
            return false;
        }
        std::mem::swap(&mut self.player, &mut previous.player);
        if handover.retimed {
            self.player.retime(&mut previous.player, handover.after);
        }
        self.take_releases(previous, tracks);
        self.mode = previous.mode;
        self.dispatched_stops = previous.dispatched_stops;
        self.seam = previous.seam;
        true
    }

    pub(crate) fn can_continue_hosted_attach_from(
        &self,
        previous: &Self,
        restored_preview: Option<&crate::midi_preview::MidiSchedule>,
    ) -> bool {
        if let Some(preview) = restored_preview {
            return preview.player.can_rebind_session(
                &preview.timeline,
                &self.timeline,
                &self.player,
            );
        }
        !previous.uses_player()
            || previous
                .player
                .can_rebind_session(&previous.timeline, &self.timeline, &self.player)
    }

    pub(crate) fn continue_session_from(&mut self, previous: &mut Self) -> bool {
        if !previous.uses_player() {
            return false;
        }
        let rebound =
            previous
                .player
                .rebind_session(&previous.timeline, &self.timeline, &mut self.player);
        if !rebound {
            return false;
        }
        std::mem::swap(&mut self.player, &mut previous.player);
        std::mem::swap(&mut self.preview_releases, &mut previous.preview_releases);
        self.mode = previous.mode;
        self.dispatched_stops = previous.dispatched_stops;
        self.seam = previous.seam;
        true
    }

    pub(crate) fn update_articulation_gates(&mut self, mixer: &ndms_mixer::Mixer) {
        for (track, gate) in self.articulation_enabled.iter_mut().enumerate() {
            *gate = mixer.track_audible(track);
            self.player.set_articulation_enabled(track, *gate);
        }
    }

    pub(crate) fn preload_slot_audio(
        &self,
        streams: &crate::streaming::Streams,
        slots: &[Vec<SessionClip>],
    ) -> Result<(), RenderError> {
        for &(segment, _) in &self.audio {
            if let SessionAudioSource::Slot {
                scene, local_frame, ..
            } = segment.source
                && let Ok(index) =
                    slots[segment.track].binary_search_by_key(&scene, |slot| slot.scene)
                && let Some((pages, window)) = slots[segment.track][index].clip.stream_window(
                    local_frame..local_frame.saturating_add(u64::from(segment.frames)),
                )
            {
                // Offline Session launches use the same slot-relative window as mixing.
                streams.wait(pages, window)?;
            }
        }
        Ok(())
    }

    pub fn render_audio(
        &self,
        track: usize,
        frames: &mut [Frame],
        slots: &[SessionClip],
        mut arrangement: impl FnMut(usize, &mut [Frame]),
    ) {
        let first = self
            .audio
            .partition_point(|(segment, _)| segment.track < track);
        for &(segment, gain) in &self.audio[first..] {
            if segment.track != track {
                break;
            }
            let offset = segment.frame_offset as usize;
            let output = &mut frames[offset..][..segment.frames as usize];
            match segment.source {
                SessionAudioSource::Arrangement => arrangement(offset, output),
                SessionAudioSource::Silence => {}
                SessionAudioSource::Slot {
                    scene, local_frame, ..
                } => {
                    if let Ok(index) = slots.binary_search_by_key(&scene, |slot| slot.scene) {
                        let end = local_frame.saturating_add(u64::from(segment.frames));
                        let clip = &slots[index].clip;
                        if gain == 1.0 {
                            clip.mix(output, local_frame..end);
                        } else if gain > 0.0 {
                            let mut session = [[0.0; 2]; MIX_FRAMES];
                            clip.mix(&mut session[..output.len()], local_frame..end);
                            for (frame, [left, right]) in output.iter_mut().zip(session) {
                                frame[0] += left * gain;
                                frame[1] += right * gain;
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn finish_block(&mut self) {
        self.seam = Seam::None;
        self.preview_releases.clear();
        if self.mode == Schedule::Chase && !self.player.has_articulation_holds() {
            self.mode = Schedule::Indexed;
        }
    }

    fn prepare_events<'s>(
        &self,
        scratch: &'s mut MidiScratch,
        instrument: &mut PlayedInstrument,
        (tempo, rate): (&TempoMap, f64),
        track: usize,
        start: u64,
        (frames, activity): (usize, Option<crate::routing_activity::ActivityBlock<'_>>),
    ) -> Option<&'s mut Vec<MidiEvent>> {
        let MidiScratch {
            input,
            output,
            intermediate,
            calls,
            ..
        } = scratch;
        let mut overflow = false;
        input.clear();
        instrument.next_event = u64::MAX;
        let end = start.saturating_add(frames as u64);
        self.segments.list(start, end, tempo, rate, calls);
        // Notes that ended while the strip was silent end now. Held ones sound on, and
        // like in Nota the ones that began there stay out.
        let mut release = std::mem::take(&mut instrument.release_ahead);
        if let Some(from) = instrument.missed_from.take()
            && !release
        {
            let from = from.max(instrument.played_until);
            // A track that has rendered ahead does not need this part of the buffer.
            let room = MAX_LOADING_REPLAY_EVENTS;
            self.timeline.arrangement_track_events_with_phase(
                track,
                from,
                u32::try_from(start.saturating_sub(from)).unwrap_or(u32::MAX),
                tempo.sample_phase(),
                |mut event| {
                    if !matches!(event.kind, MidiEventKind::NoteOn { .. }) {
                        event.frame_offset = 0;
                        release |= input.len() >= room;
                        if !release {
                            input.push(self.timeline.playback_event(event));
                        }
                    }
                },
            );
        }
        if release {
            input.clear();
            input.push(MidiEvent {
                frame_offset: 0,
                track,
                role: 0,
                channel: 0,
                kind: MidiEventKind::AllNotesOff,
            });
        }
        if instrument.played_until <= start {
            instrument.played_until = 0;
        }
        let played_until = instrument.played_until;
        if self.live.parked.is_none() && !self.preview_releases.is_empty() {
            let first = self
                .preview_releases
                .partition_point(|event| event.track < track);
            for &event in self.preview_releases[first..]
                .iter()
                .take_while(|event| event.track == track)
            {
                overflow |= !push_bounded(input, event);
            }
            // SAFETY: the caller renders this track alone.
            unsafe { self.lanes[track].write() }.observe(&self.timeline, track, input);
        }
        if self.live.parked.is_some() {
            // The transport is stopped. Only the live input runs through this graph.
        } else if self.uses_player() {
            let first = self
                .ordered
                .partition_point(|(_, event)| event.track < track);
            for &(_, event) in &self.ordered[first..] {
                if event.track != track {
                    break;
                }
                if start + u64::from(event.frame_offset) < played_until {
                    continue;
                }
                overflow |= !push_bounded(input, self.timeline.playback_event(event));
            }
        } else {
            for event in self.player.note_edit_events(track, start) {
                overflow |= !push_bounded(input, event);
            }
            if self.seam == Seam::Loop
                && let Some(releases) = &self.loop_releases
            {
                let first = releases.partition_point(|event| event.track < track);
                for &event in releases[first..]
                    .iter()
                    .take_while(|event| event.track == track)
                {
                    overflow |= !push_bounded(input, self.timeline.playback_event(event));
                }
            }
            let articulation_enabled = self.articulation_enabled[track];
            let plays = |origin: u64, event: &MidiEvent| {
                if origin.saturating_add(u64::from(event.frame_offset)) < played_until {
                    return false;
                }
                articulation_enabled
                    || !matches!(
                        event.kind,
                        ndms_midi::MidiEventKind::Articulation { .. }
                            | ndms_midi::MidiEventKind::ArticulationAction { .. }
                    )
            };
            self.timeline.arrangement_track_events_with_phase(
                track,
                start,
                frames as u32,
                tempo.sample_phase(),
                |event| {
                    if plays(start, &event) {
                        overflow |= !push_bounded(input, self.timeline.playback_event(event));
                    }
                },
            );
            let moves = self.timeline.has_moves(track);
            let phase = tempo.sample_phase();
            if moves {
                let window = start..end;
                self.timeline
                    .arrangement_moves(track, calls, window, phase, |event| {
                        let event = self.timeline.playback_event(event);
                        overflow |= !insert_in_order(input, event);
                    });
            }
            if matches!(instrument.instrument, TrackInstrument::Rack(..))
                && instrument.chain.is_empty()
            {
                self.timeline.arrangement_track_events_with_phase(
                    track,
                    end,
                    ndms_effects::RAMP_FRAMES as u32,
                    tempo.sample_phase(),
                    |event| {
                        if plays(end, &event) {
                            let frame = end + u64::from(event.frame_offset);
                            instrument.next_event = instrument.next_event.min(frame);
                        }
                    },
                );
                let ahead = end.saturating_add(ndms_effects::RAMP_FRAMES as u64);
                let ahead = end..ahead.min(self.segments.end);
                if moves && !ahead.is_empty() {
                    self.segments.list(end, ahead.end, tempo, rate, calls);
                    self.timeline
                        .arrangement_moves(track, calls, ahead, phase, |event| {
                            let frame = end + u64::from(event.frame_offset);
                            instrument.next_event = instrument.next_event.min(frame);
                        });
                    self.segments.list(start, end, tempo, rate, calls);
                }
            }
        }
        let has_lanes = self.live.parked.is_none() && self.timeline.has_lanes(track);
        if has_lanes {
            // SAFETY: the caller renders this track alone.
            overflow |= !unsafe { self.send_lanes(calls, input, track, start, tempo, rate) };
        }
        if overflow || !self.live.merge(input, track, start) {
            return None;
        }
        if has_lanes {
            // SAFETY: the caller renders this track alone.
            unsafe { self.lanes[track].write() }.observe(&self.timeline, track, input);
        }
        if let Some(activity) = activity
            && input.iter().any(is_activity_event)
        {
            activity.midi(track, false);
        }
        if instrument.chain.is_empty() {
            instrument.wire.remember(input, self.live.pending_at(start));
            return Some(input);
        }
        output.clear();
        let sampling = if let Some(frame) = self.live.parked {
            Sampling::Parked(tempo.frame_to_beat(frame, rate))
        } else if self.active_slot(track).is_some() {
            Sampling::BlockStart
        } else {
            Sampling::SongGrid
        };
        // Built-in and Custom voices treat AllNotesOff as a track-wide panic.
        let track_panic = match &instrument.instrument {
            TrackInstrument::Leaf(leaf) => leaf.has_device(),
            TrackInstrument::Rack(..) => instrument.rack_track_panic,
            TrackInstrument::Custom(_) => true,
            _ => false,
        };
        // A Session scene may run at its own tempo. A Tempo lane replaces it.
        let clocks = if self.live.parked.is_none() && self.uses_player() && !tempo.has_tempo_lane()
        {
            self.clocks.as_slice()
        } else {
            &[]
        };
        if !instrument.chain.process(
            &self.timeline,
            (
                AutomationClock::Song { tempo, rate },
                instrument.segment,
                clocks,
            ),
            start,
            (frames as u32, track, activity, sampling, track_panic),
            (&mut *input, &self.live.replayed_notes),
            (&mut *output, intermediate),
        ) {
            return None;
        }
        // A note that an effect held through an edit still has the previous index.
        for event in &mut *output {
            event.track = track;
        }
        instrument
            .wire
            .remember(output, self.live.pending_at(start));
        Some(output)
    }

    pub(crate) fn prepare_routed_events(
        &mut self,
        tracks: &mut [crate::TrackSource],
        tempo: &TempoMap,
        rate: f64,
        start: u64,
        (frames, activity): (usize, Option<crate::routing_activity::ActivityBlock<'_>>),
        keys: &mut crate::midi_keys::MidiKeys,
    ) -> bool {
        let Some(mut routes) = self.routes.take() else {
            return true;
        };
        let mut scratch = self.take_scratch();
        let mut capture = std::mem::take(self.routed_capture.get_mut());
        let mut valid = true;
        for (track, own) in routes.wires().iter_mut().enumerate() {
            let (Some(own), crate::TrackSource::Instrument(instrument)) = (own, &mut tracks[track])
            else {
                continue;
            };
            own.clear();
            if let Some(events) = self.prepare_events(
                &mut scratch,
                instrument,
                (tempo, rate),
                track,
                start,
                (frames, activity),
            ) {
                own.extend_from_slice(events);
                if capture.enabled() {
                    for &event in own.iter() {
                        if capture.takes(event.kind) {
                            valid &= capture.push(start, None, event);
                        }
                    }
                }
            } else {
                valid = false;
            }
        }
        keys.capture(routes.wires(), frames);
        keys.capture_scales(tracks, frames);
        self.routes = Some(routes);
        self.return_scratch(scratch);
        self.capturing = capture.enabled() && !capture.source_wires;
        *self.routed_capture.get_mut() = capture;
        valid
    }

    /// Render one track. Several threads can render different tracks at once.
    ///
    /// # Safety
    /// No other thread may render this track at the same time. While routed
    /// MIDI is captured, tracks that receive it must render one after another.
    pub unsafe fn process<'s>(
        &self,
        scratch: &'s mut MidiScratch,
        instrument: &mut PlayedInstrument,
        (tempo, rate): (&TempoMap, f64),
        track: usize,
        (start, playing): (u64, bool),
        (frames, keys, activity, cc): (
            &mut [Frame],
            InstrumentKeys<'_>,
            Option<crate::routing_activity::ActivityBlock<'_>>,
            &[crate::midi_effects::CcRoute],
        ),
    ) -> Option<&'s [MidiEvent]> {
        let clip_lengths = matches!(instrument.instrument, TrackInstrument::Rack(..))
            && instrument.chain.preserves_note_lengths()
            && !self.is_receiver(track);
        let events = if let Some((pcm, events)) = keys.prepared {
            frames.copy_from_slice(pcm);
            scratch.input.clear();
            scratch.input.extend_from_slice(events);
            &mut scratch.input
        } else {
            instrument.begin_part_block();
            if let Some(routes) = &self.routes
                && routes.participates(track)
            {
                let capture = self.capturing && routes.is_receiver(track);
                // SAFETY: the caller renders this track alone.
                let events = unsafe {
                    routes.gather(
                        &mut scratch.merged,
                        track,
                        self.live.pending_at(start),
                        instrument.instrument.suppress_midi_note_replays(),
                        (
                            matches!(
                                instrument.instrument,
                                TrackInstrument::ExternalMidi(Some(_))
                            ),
                            instrument.instrument.output_manages_note_releases(),
                            instrument.instrument.custom_device().is_some(),
                        ),
                        Some(&self.timeline),
                    )
                }?;
                if capture {
                    // SAFETY: the caller renders receivers one after another.
                    let capture = unsafe { self.routed_capture.write() };
                    for &event in events.iter().filter(|event| {
                        matches!(
                            event.kind.with_normalized_controller(),
                            MidiEventKind::Controller { .. }
                        )
                    }) {
                        if !capture.push(start, Some(track), event) {
                            return None;
                        }
                    }
                }
                events
            } else {
                let events = self.prepare_events(
                    scratch,
                    instrument,
                    (tempo, rate),
                    track,
                    start,
                    (frames.len(), activity),
                )?;
                if instrument.instrument.suppress_midi_note_replays() {
                    events.retain(|&event| {
                        !midi_routes::is_replayed_note(event, self.live.pending_at(start))
                    });
                }
                events
            }
        };
        let restores = &mut instrument.wire.restores;
        if !restores.is_empty() {
            let count = restores.len();
            if events.capacity() - events.len() < count {
                return None;
            }
            events.append(restores);
            events.rotate_right(count);
        }
        if !frames.is_empty()
            && let Some(loading) = &mut instrument.loading_midi
        {
            if instrument.bypassed {
                loading.remember(events);
            } else {
                if !loading.resume(track, events) {
                    return None;
                }
                loading.clear();
            }
        }
        crate::midi_effects::update_cc(cc, instrument);
        let keys = InstrumentKeys {
            notes: ndms_racks::NoteTimelines {
                expression: Some(&self.timeline),
                lengths: clip_lengths.then_some(&self.timeline),
            },
            rack_replays: self.live.pending_at(start),
            external_replays: &self.live.replayed_notes,
            parked: self
                .live
                .parked
                .map(|frame| tempo.frame_to_beat(frame, rate)),
            stopped: self.live.parked.is_some() || self.instruments_idle,
            scene_meter: self.player.scene_meter(),
            ..keys
        };
        if keys.prepared.is_none() {
            if instrument.bypassed {
                if let Some(mut fade) = instrument.bypass_fade.take() {
                    instrument.render(tempo, rate, start, (frames, keys), &mut []);
                    for frame in frames.iter_mut() {
                        fade.start = (fade.start + 1).min(fade.end);
                        let gain = (fade.end - fade.start) as f32 / fade.end as f32;
                        frame[0] *= gain;
                        frame[1] *= gain;
                    }
                    if fade.start == fade.end {
                        instrument.instrument.reset();
                    } else {
                        instrument.bypass_fade = Some(fade);
                    }
                }
            } else if self.live.parked.is_none()
                && self.mode == Schedule::Session
                && !tempo.has_tempo_lane()
            {
                render_session(
                    instrument,
                    &self.clocks,
                    (AutomationClock::Song { tempo, rate }, rate),
                    start,
                    (frames, keys),
                    events,
                );
            } else {
                instrument.render(tempo, rate, start, (frames, keys), events);
            }
        }
        if playing && self.live.parked.is_none() {
            for volume in &instrument.clip_volume {
                volume.apply(frames, start, tempo, rate);
            }
        }
        if !instrument.instrument.custom_faulted() {
            if let Some(activity) = activity {
                activity.instrument(track, frames, keys.direct);
                if events.iter().any(is_activity_event) {
                    activity.midi(track, true);
                }
            }
            let sounding = !instrument.bypassed && instrument.instrument.has_device();
            // SAFETY: the caller renders this track alone.
            unsafe {
                self.live
                    .observe(track, events, (&instrument.instrument, sounding), frames);
            }
        }
        Some(events.as_slice())
    }
}

pub(crate) fn is_activity_event(event: &MidiEvent) -> bool {
    !matches!(event.kind, ndms_midi::MidiEventKind::AllNotesOff)
}

pub(crate) fn push_bounded<T>(events: &mut Vec<T>, event: T) -> bool {
    if events.len() < events.capacity() {
        events.push(event);
        true
    } else {
        false
    }
}

fn allocated<T>(capacity: usize) -> Result<Vec<T>, RenderError> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(capacity)
        .map_err(RenderError::MidiAllocation)?;
    Ok(buffer)
}

fn render_session(
    instrument: &mut PlayedInstrument,
    clocks: &[ClockPoint],
    (song, rate): (AutomationClock<'_>, f64),
    start: u64,
    (frames, keys): (&mut [Frame], InstrumentKeys<'_>),
    mut events: &mut [MidiEvent],
) {
    for (index, clock) in clocks.iter().enumerate() {
        let end = clocks
            .get(index + 1)
            .map_or(frames.len(), |next| next.offset);
        let count = events.partition_point(|event| (event.frame_offset as usize) < end);
        let (current, remaining) = events.split_at_mut(count);
        for event in current.iter_mut() {
            event.frame_offset -= clock.offset as u32;
        }
        let origin = start.saturating_add(clock.offset as u64);
        let keys = InstrumentKeys {
            scene_meter: clock.meter,
            ..keys.span(clock.offset, end)
        };
        let range = (&mut frames[clock.offset..end], keys);
        let session = song.session(origin, clock);
        if instrument.needs_render_spans(keys) {
            instrument.render_automated(session, rate, origin, range, current);
        } else {
            let call = session.call(instrument.segment, origin, end - clock.offset);
            instrument.set_rack_ramp(call.left(origin), origin, current, 0);
            instrument.set_midi_call(session.midi_call(call), keys);
            instrument.process_range(range, current, rate, origin, clock.beat, clock.bpm);
        }
        events = remaining;
    }
}

#[cfg(test)]
#[test]
fn routed_capture_round_trips_destination_indices() {
    let event = MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::AllNotesOff,
    };
    for destination in [None, Some(0), Some(17), Some(usize::MAX - 1)] {
        let captured = RoutedMidiEvent::new(12, 1, destination, event);
        assert_eq!(captured.destination(), destination);
    }
}
