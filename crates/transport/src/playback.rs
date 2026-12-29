// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Transport.{h,cpp}, RenderBlockLoop.cpp, and RenderSessionAndMonitor.cpp at Nota ea4778c2.

use std::ops::Range;

use serde_json::Value;

use crate::{ClickAccent, MeterMap, MeterMarker, TempoMap, TimeError, nonnegative_beat};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    CountIn,
    Playing { recording: bool },
}

#[derive(Clone, Copy, Debug)]
struct CountIn {
    elapsed: u64,
    frames: u64,
    frames_per_pulse: f64,
    pulses: u64,
    marker: MeterMarker,
    recording: bool,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Stopped,
    CountIn(CountIn),
    Playing { recording: bool },
}

#[derive(Clone, Debug)]
struct ArrangementLoop {
    beats: Range<f64>,
    wraps: bool,
}

#[derive(Clone, Debug)]
pub struct Transport {
    sample_rate: f64,
    tempo: TempoMap,
    meter: MeterMap,
    state: State,
    metronome: bool,
    anchor_beat: f64,
    origin_sample: f64,
    origin_beat: f64,
    elapsed: u64,
    stream_frame: u64,
    arrangement_loop: Option<ArrangementLoop>,
}

impl Transport {
    pub fn new(
        sample_rate: impl Into<f64>,
        tempo: TempoMap,
        meter: MeterMap,
    ) -> Result<Self, TimeError> {
        let sample_rate = sample_rate.into();
        if !(0.5..=f64::from(u32::MAX)).contains(&sample_rate) {
            return Err(TimeError::SampleRate);
        }
        Ok(Self {
            sample_rate,
            tempo,
            meter,
            state: State::Stopped,
            metronome: false,
            anchor_beat: 0.0,
            origin_sample: 0.0,
            origin_beat: 0.0,
            elapsed: 0,
            stream_frame: 0,
            arrangement_loop: None,
        })
    }

    pub fn from_manifest(manifest: &Value, sample_rate: impl Into<f64>) -> Result<Self, TimeError> {
        let mut result = Self::new(
            sample_rate,
            TempoMap::from_manifest(manifest)?,
            MeterMap::from_manifest(manifest)?,
        )?;
        let saved = &manifest["transport"];
        result.set_metronome(saved["metronomeOn"].as_bool().unwrap_or(false));
        if saved["loopOn"].as_bool() == Some(true) {
            let start = saved["loopStart"].as_f64().ok_or(TimeError::Loop)?;
            let end = saved["loopEnd"].as_f64().ok_or(TimeError::Loop)?;
            result.set_loop(Some(start..end))?;
        }
        Ok(result)
    }

    pub fn tempo(&self) -> &TempoMap {
        &self.tempo
    }

    pub fn meter(&self) -> &MeterMap {
        &self.meter
    }

    /// Change maps on the control side, keeping the playhead at its musical position.
    pub fn set_tempo(&mut self, tempo: TempoMap) -> Result<(), TimeError> {
        if let Some(arrangement_loop) = &self.arrangement_loop {
            self.validate_loop(&arrangement_loop.beats, &tempo)?;
        }
        let beat = self.position_beats();
        self.tempo = tempo;
        self.place(beat);
        self.update_loop_entry();
        Ok(())
    }

    pub fn set_meter_markers(&mut self, markers: &[MeterMarker]) -> Result<(), TimeError> {
        self.meter = MeterMap::new(markers)?;
        Ok(())
    }

    pub fn set_metronome(&mut self, enabled: bool) {
        self.metronome = enabled;
    }

    pub fn set_loop(&mut self, beats: Option<Range<f64>>) -> Result<(), TimeError> {
        if let Some(beats) = beats {
            self.validate_loop(&beats, &self.tempo)?;
            if self
                .arrangement_loop
                .as_ref()
                .is_some_and(|current| current.beats == beats)
            {
                return Ok(());
            }
            self.arrangement_loop = Some(ArrangementLoop {
                beats,
                wraps: false,
            });
            self.update_loop_entry();
        } else {
            self.arrangement_loop = None;
        }
        Ok(())
    }

    pub fn state(&self) -> PlaybackState {
        match self.state {
            State::Stopped => PlaybackState::Stopped,
            State::CountIn(_) => PlaybackState::CountIn,
            State::Playing { recording } => PlaybackState::Playing { recording },
        }
    }

    pub fn position_beats(&self) -> f64 {
        if self.elapsed != 0 {
            self.tempo
                .beat_at_sample(self.song_sample(), self.sample_rate)
        } else {
            self.origin_beat
        }
    }

    pub fn song_frame(&self) -> u64 {
        self.song_sample().round() as u64
    }

    pub fn stream_frame(&self) -> u64 {
        self.stream_frame
    }

    pub fn seek(&mut self, beat: f64) -> Result<(), TimeError> {
        if !nonnegative_beat(beat) {
            return Err(TimeError::Position);
        }
        self.anchor_beat = beat;
        self.place(beat);
        self.update_loop_entry();
        Ok(())
    }

    pub fn play(&mut self, recording: bool) {
        if !matches!(self.state, State::Playing { .. }) {
            self.update_loop_entry();
        }
        self.state = State::Playing { recording };
    }

    /// Count-in uses the destination meter's pattern and tempo while the song is stopped.
    pub fn play_with_count_in(&mut self, bars: u32, recording: bool) -> Result<(), TimeError> {
        if bars == 0 || matches!(self.state, State::Playing { .. }) {
            self.play(recording);
            return Ok(());
        }
        let marker = self.meter.at_beat(self.anchor_beat).marker;
        let pulses = u64::from(bars) * u64::from(marker.pulses_per_bar());
        let frames_per_beat = self.sample_rate * 60.0 / self.tempo.clock_bpm(self.anchor_beat);
        let frames_per_pulse =
            marker.beats_per_bar() * frames_per_beat / f64::from(marker.pulses_per_bar());
        let frames = (pulses as f64 * frames_per_pulse).round() as u64;
        if frames == 0 || frames == u64::MAX {
            return Err(TimeError::CountIn);
        }
        self.state = State::CountIn(CountIn {
            elapsed: 0,
            frames,
            frames_per_pulse,
            pulses,
            marker,
            recording,
        });
        Ok(())
    }

    /// Rewind to the insert marker and cancel any pending launch.
    pub fn stop(&mut self) {
        self.state = State::Stopped;
        self.place(self.anchor_beat);
        self.update_loop_entry();
    }

    /// Render a block in allocation-free segments, split at tempo points, loop ends
    /// and count-in completion. Segment offsets are relative to this block.
    pub fn process_block(&mut self, frames: u32, mut render: impl FnMut(RenderSegment<'_>)) {
        let mut offset = 0;
        while offset < frames {
            let mut length = frames - offset;
            let loop_end = self.wrap_end();
            let loop_remaining = loop_end.map(|end| end.remaining);
            match self.state {
                State::Playing { .. } => {
                    if let Some(loop_remaining) = loop_remaining {
                        length = length.min(loop_remaining.min(u64::from(u32::MAX)) as u32);
                    }
                    if let Some(until_change) = self.tempo.frames_to_next_change(
                        self.origin_sample,
                        self.elapsed,
                        self.sample_rate,
                    ) {
                        length = length.min(until_change);
                    }
                }
                State::CountIn(count) => {
                    length =
                        length.min((count.frames - count.elapsed).min(u64::from(u32::MAX)) as u32);
                }
                State::Stopped => {}
            }
            render(RenderSegment {
                frames: length,
                block_offset: offset,
                stream_frame: self.stream_frame,
                song_sample: self.song_sample(),
                beat: self.position_beats(),
                transport: self,
                loop_end,
            });
            offset += length;
            self.stream_frame = self.stream_frame.saturating_add(u64::from(length));
            match &mut self.state {
                State::Playing { .. } => {
                    self.elapsed = self.elapsed.saturating_add(u64::from(length));
                    if loop_remaining == Some(u64::from(length)) {
                        let start = self.arrangement_loop.as_ref().unwrap().beats.start;
                        self.place(start);
                    }
                }
                State::CountIn(count) => {
                    count.elapsed += u64::from(length);
                    if count.elapsed == count.frames {
                        let recording = count.recording;
                        self.play(recording);
                    }
                }
                State::Stopped => {}
            }
        }
    }

    fn place(&mut self, beat: f64) {
        self.origin_sample = self.tempo.sample_at(beat, self.sample_rate);
        self.origin_beat = beat;
        self.elapsed = 0;
    }

    fn song_sample(&self) -> f64 {
        self.origin_sample + self.elapsed as f64
    }

    fn update_loop_entry(&mut self) {
        if let Some(arrangement_loop) = &mut self.arrangement_loop {
            let end = self
                .tempo
                .sample_at(arrangement_loop.beats.end, self.sample_rate);
            // A seek or a loop edit at or beyond the seam plays on through.
            arrangement_loop.wraps = round_offset(end - self.origin_sample) > self.elapsed as f64;
        }
    }

    fn validate_loop(&self, beats: &Range<f64>, tempo: &TempoMap) -> Result<(), TimeError> {
        if !nonnegative_beat(beats.start)
            || !nonnegative_beat(beats.end)
            || tempo.sample_at(beats.end, self.sample_rate)
                - tempo.sample_at(beats.start, self.sample_rate)
                < 0.5
        {
            return Err(TimeError::Loop);
        }
        Ok(())
    }

    fn wrap_end(&self) -> Option<LoopEnd> {
        self.arrangement_loop
            .as_ref()
            .filter(|arrangement_loop| arrangement_loop.wraps)
            .map(|arrangement_loop| LoopEnd {
                beat: arrangement_loop.beats.end,
                remaining: (round_offset(
                    self.tempo
                        .sample_at(arrangement_loop.beats.end, self.sample_rate)
                        - self.origin_sample,
                ) - self.elapsed as f64) as u64,
            })
    }
}

#[derive(Clone, Debug)]
pub struct BeatEvent<T> {
    pub beat: f64,
    pub value: T,
}

#[derive(Clone, Debug)]
pub struct EventSchedule<T> {
    events: Vec<BeatEvent<T>>,
}

impl<T> EventSchedule<T> {
    pub fn new(mut events: Vec<BeatEvent<T>>) -> Result<Self, TimeError> {
        if events.iter().any(|event| !nonnegative_beat(event.beat)) {
            return Err(TimeError::Position);
        }
        events.sort_by(|first, second| first.beat.partial_cmp(&second.beat).unwrap());
        Ok(Self { events })
    }
}

#[derive(Clone, Copy)]
struct LoopEnd {
    beat: f64,
    remaining: u64,
}

pub struct RenderSegment<'a> {
    pub frames: u32,
    pub block_offset: u32,
    pub stream_frame: u64,
    /// Fractional song frame for resampling and phase continuity.
    pub song_sample: f64,
    pub beat: f64,
    transport: &'a Transport,
    loop_end: Option<LoopEnd>,
}

impl RenderSegment<'_> {
    pub fn state(&self) -> PlaybackState {
        self.transport.state()
    }

    pub fn bpm(&self) -> f64 {
        self.transport.tempo.clock_bpm(self.beat)
    }

    /// Scheduled events in stable order, with their nearest-frame offsets in the
    /// original block. The block and loop ranges are both half-open.
    pub fn events<'a, T>(
        &'a self,
        schedule: &'a EventSchedule<T>,
    ) -> impl Iterator<Item = (u32, &'a BeatEvent<T>)> + 'a {
        let playing = matches!(self.transport.state, State::Playing { .. });
        let start = schedule.events.partition_point(|event| {
            event.beat < self.transport.origin_beat
                || self.event_offset(event.beat, round_offset) < 0.0
        });
        schedule.events[start..]
            .iter()
            .take_while(move |event| playing && self.before_loop_end(event.beat))
            .map(|event| (self.event_offset(event.beat, round_offset), event))
            .take_while(|(offset, _)| *offset < f64::from(self.frames))
            .map(|(offset, event)| (self.block_offset + offset as u32, event))
    }

    /// Metronome and count-in pulses, including muted pulses that end a click.
    pub fn clicks(&self) -> impl Iterator<Item = (u32, ClickAccent)> + '_ {
        let transport = self.transport;
        let playing = matches!(transport.state, State::Playing { .. }) && transport.metronome;
        let beat_before = transport
            .tempo
            .beat_at_sample(self.song_sample - 1.0, transport.sample_rate);
        let song = transport
            .meter
            .clicks_from(beat_before.max(transport.origin_beat))
            .take_while(move |(beat, _)| playing && self.before_loop_end(*beat))
            .filter(|(beat, _)| *beat >= transport.origin_beat)
            .map(|(beat, accent)| (self.event_offset(beat, f64::ceil), accent))
            .skip_while(|(offset, _)| *offset < 0.0)
            .take_while(|(offset, _)| *offset < f64::from(self.frames))
            .map(|(offset, accent)| (self.block_offset + offset as u32, accent));
        let count = match transport.state {
            State::CountIn(count) => Some(count),
            _ => None,
        };
        song.chain(count.into_iter().flat_map(move |count| {
            let from = (count.elapsed as f64 / count.frames_per_pulse).floor() as u64;
            (from.saturating_sub(1)..count.pulses)
                .map(move |pulse| {
                    let frame = (pulse as f64 * count.frames_per_pulse).ceil() as u64;
                    (frame, count.marker.click_accent(pulse))
                })
                .skip_while(move |(frame, _)| *frame < count.elapsed)
                .take_while(move |(frame, _)| *frame < count.elapsed + u64::from(self.frames))
                .map(move |(frame, accent)| {
                    (self.block_offset + (frame - count.elapsed) as u32, accent)
                })
        }))
    }

    fn before_loop_end(&self, beat: f64) -> bool {
        self.loop_end.is_none_or(|end| beat < end.beat)
    }

    fn event_offset(&self, beat: f64, quantize: fn(f64) -> f64) -> f64 {
        let sample = self
            .transport
            .tempo
            .sample_at(beat, self.transport.sample_rate);
        // Round from the seek or loop origin so callback size cannot alter the rounding.
        let offset =
            quantize(sample - self.transport.origin_sample) - self.transport.elapsed as f64;
        if let Some(end) = self.loop_end {
            // Keep an event strictly before the seam in the outgoing pass, even
            // when its quantized frame would coincide with the incoming downbeat.
            offset.min(end.remaining as f64 - 1.0)
        } else {
            offset
        }
    }
}

fn round_offset(offset: f64) -> f64 {
    (offset + 0.5).floor()
}
