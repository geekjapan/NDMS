// SPDX-License-Identifier: AGPL-3.0-only

use ndms_clip::Clip;
use ndms_midi::{
    MidiEvent, MidiPlayer, MidiTimeline, SessionAudioSegment, SessionAudioSource, SessionMeter,
};
use ndms_midi_effects::MAX_BLOCK_NOTES;
use ndms_transport::TempoMap;

use crate::{
    Frame, LIVE_MIDI_CAPACITY, MIX_FRAMES, RenderError,
    live_midi::LiveMidi,
    rack::{TrackInstrument, TrackMidi},
    session_playback::{SceneError, SessionTransition, scene_error},
};

const PLAYER_EVENTS: usize = 16_384;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Schedule {
    Indexed,
    Chase,
    Session,
}

pub(crate) struct ClockPoint {
    pub offset: usize,
    pub beat: f64,
    pub bpm: f64,
    pub meter: Option<SessionMeter>,
}

pub(crate) struct PlayedInstrument {
    pub instrument: TrackInstrument,
    pub chain: TrackMidi,
    pub dynamic_clock: bool,
}

impl PlayedInstrument {
    pub fn custom_faulted(&self) -> bool {
        self.instrument.custom_faulted() || self.chain.custom_faulted()
    }

    pub fn reset(&mut self) {
        self.chain.reset();
        self.instrument.reset();
    }

    fn render(
        &mut self,
        tempo: &TempoMap,
        rate: u32,
        start: u64,
        frames: &mut [Frame],
        events: &mut [MidiEvent],
    ) {
        let clock = |frame| {
            let beat = tempo.frame_to_beat(frame, rate);
            (beat, tempo.bpm_at(beat))
        };
        if !self.dynamic_clock {
            let (beat, bpm) = clock(start);
            self.instrument
                .process(frames, events, rate, start, beat, bpm);
            return;
        }
        let mut cursor = 0;
        for (offset, frame) in frames.iter_mut().enumerate() {
            let first = cursor;
            while cursor < events.len() && events[cursor].frame_offset == offset as u32 {
                events[cursor].frame_offset = 0;
                cursor += 1;
            }
            let start = start.saturating_add(offset as u64);
            let (beat, bpm) = clock(start);
            self.instrument.process(
                std::slice::from_mut(frame),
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

pub(crate) struct MidiRender {
    pub timeline: MidiTimeline,
    pub player: MidiPlayer,
    mode: Schedule,
    dispatched_stops: bool,
    ordered: Vec<(usize, MidiEvent)>,
    clocks: Vec<ClockPoint>,
    transitions: Vec<SessionTransition>,
    audio: Vec<(SessionAudioSegment, f32)>,
    input: Vec<MidiEvent>,
    output: Vec<MidiEvent>,
    intermediate: Vec<MidiEvent>,
    pub(crate) live: LiveMidi,
}

impl MidiRender {
    pub fn new(
        timeline: MidiTimeline,
        effects: bool,
        staged: bool,
        audio: bool,
        tracks: usize,
    ) -> Result<Self, RenderError> {
        let input = timeline
            .arrangement_max_track_events(MIX_FRAMES as u32)
            .max(PLAYER_EVENTS)
            .checked_add(LIVE_MIDI_CAPACITY)
            .ok_or(RenderError::MidiCapacity)?;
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
        Ok(Self {
            timeline,
            player,
            mode: Schedule::Indexed,
            dispatched_stops: false,
            ordered: allocated(PLAYER_EVENTS)?,
            clocks: allocated(MIX_FRAMES)?,
            transitions: allocated(PLAYER_EVENTS)?,
            audio: allocated(if audio { PLAYER_EVENTS } else { 0 })?,
            input: allocated(input)?,
            output: allocated(output)?,
            intermediate: allocated(if staged { output } else { 0 })?,
            live: LiveMidi::new(tracks)?,
        })
    }

    pub(crate) fn start_session_only(&mut self, frame: u64) {
        self.player.sync_session_only(frame);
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

    pub fn uses_player(&self) -> bool {
        self.mode != Schedule::Indexed
    }

    pub fn seek(&mut self, frame: u64) {
        self.live.reset();
        if frame == 0 {
            self.player.sync_arrangement(frame);
            self.mode = Schedule::Indexed;
            self.dispatched_stops = false;
        } else {
            self.player.seek(frame);
            self.mode = Schedule::Chase;
        }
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
            self.player.sync_session_only(frame);
        } else if self.mode == Schedule::Indexed {
            self.player.sync_arrangement(frame);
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
        start: u64,
        frames: u32,
        mut emit: impl FnMut(SessionTransition),
    ) -> bool {
        if !self.uses_player() {
            return true;
        }
        let Self {
            timeline,
            player,
            ordered,
            clocks,
            dispatched_stops,
            transitions,
            audio,
            ..
        } = self;
        ordered.clear();
        clocks.clear();
        transitions.clear();
        audio.clear();
        let mut overflow = false;
        let mut transition_overflow = false;
        let mut audio_overflow = false;
        let result = player.process_session(
            timeline,
            frames,
            |event| {
                overflow |= !push_bounded(ordered, (ordered.len(), event));
            },
            |change| {
                if change.started || change.frame_offset != 0 || !*dispatched_stops {
                    transition_overflow |= !push_bounded(
                        transitions,
                        SessionTransition {
                            track: change.track,
                            scene: change.scene,
                            frame: start.saturating_add(u64::from(change.frame_offset)),
                            started: change.started,
                        },
                    );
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
            transitions.iter().copied().for_each(&mut emit);
        } else {
            player.return_to_arrangement();
            *dispatched_stops = true;
        }
        valid
    }

    pub fn render_audio(
        &self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        clips: &[Clip],
        slots: &[SessionClip],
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
                SessionAudioSource::Arrangement => {
                    let start = start.saturating_add(offset as u64);
                    let end = start.saturating_add(u64::from(segment.frames));
                    for clip in clips {
                        clip.mix(output, start..end);
                    }
                }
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
        if self.mode == Schedule::Chase {
            self.mode = Schedule::Indexed;
        }
    }

    pub fn process(
        &mut self,
        instrument: &mut PlayedInstrument,
        tempo: &TempoMap,
        rate: u32,
        track: usize,
        start: u64,
        frames: &mut [Frame],
    ) -> Option<&[MidiEvent]> {
        let mut overflow = false;
        self.input.clear();
        if self.live.preview {
            // The transport is stopped. Only the live input runs through this graph.
        } else if self.uses_player() {
            let first = self
                .ordered
                .partition_point(|(_, event)| event.track < track);
            for &(_, event) in &self.ordered[first..] {
                if event.track != track {
                    break;
                }
                overflow |= !push_bounded(&mut self.input, event);
            }
        } else {
            self.timeline
                .arrangement_track_events(track, start, frames.len() as u32, |event| {
                    overflow |= !push_bounded(&mut self.input, event);
                });
        }
        if overflow || !self.live.merge(&mut self.input, track, start) {
            return None;
        }
        let events = if instrument.chain.is_empty() {
            &mut self.input
        } else {
            self.output.clear();
            let beat = tempo.frame_to_beat(start, rate);
            overflow |= !instrument.chain.process(
                &self.timeline,
                (start, beat, tempo.bpm_at(beat)),
                frames.len() as u32,
                &self.input,
                &mut self.output,
                &mut self.intermediate,
            );
            &mut self.output
        };
        if !overflow {
            if !self.live.preview && self.mode == Schedule::Session && !instrument.dynamic_clock {
                render_session(instrument, &self.clocks, rate, start, frames, events);
            } else {
                instrument.render(tempo, rate, start, frames, events);
            }
            if !instrument.custom_faulted() {
                self.live
                    .observe(track, events, &instrument.instrument, frames);
            }
        }
        (!overflow).then_some(events.as_slice())
    }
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
    rate: u32,
    start: u64,
    frames: &mut [Frame],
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
        instrument.instrument.process(
            &mut frames[clock.offset..end],
            current,
            rate,
            start.saturating_add(clock.offset as u64),
            clock.beat,
            clock.bpm,
        );
        events = remaining;
    }
}
