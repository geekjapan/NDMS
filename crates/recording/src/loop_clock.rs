// SPDX-License-Identifier: AGPL-3.0-only
// The playhead's laps over the song loop while tempo edits move the loop's frames, after Nota
// ea4778c2 (Transport.h 47-59, RenderBlockLoop.cpp 284-325 and 536-555).

use std::ops::Range;

use ndms_transport::TempoMap;
use serde::{Deserialize, Serialize};

use crate::{
    LeadIn, ProjectTempo, RecordingConfig, RecordingError, RecordingSpan, SessionSpan, TakeFrame,
    passes::Passes, spool::MAX_TAKES,
};

/// The song loop on the clock of a tempo edit.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct LoopRegion {
    /// The position that the playhead continues from.
    pub landing: u64,
    /// The frames from there to the loop end.
    pub remaining: u64,
    pub start: u64,
    pub frames: u64,
    /// The playhead was past the new loop end, so another lap starts with the edit.
    pub wrapped: bool,
}

impl LoopRegion {
    /// The loop for a playhead that keeps its sample, and the beat it lands on.
    pub fn keep_time(tempo: &TempoMap, beats: [f64; 2], rate: u32, position: u64) -> (f64, Self) {
        let region = Self::reaching(tempo, beats, rate, position as f64);
        let beat = if region.wrapped {
            beats[0]
        } else {
            tempo.frame_to_beat(position, rate)
        };
        (beat, region)
    }

    /// The loop for a playhead that waits on `beat` until its take starts.
    pub fn waiting(tempo: &TempoMap, beats: [f64; 2], rate: u32, beat: f64) -> Self {
        Self::reaching(tempo, beats, rate, tempo.sample_at(beat, rate))
    }

    /// A playhead past the loop end continues from the loop start.
    fn reaching(tempo: &TempoMap, beats: [f64; 2], rate: u32, sample: f64) -> Self {
        let region = Self::landing(tempo, beats, rate, sample, false);
        // Renderer::wrap_passed_loop tests the same rounded end.
        if region.start + region.frames <= region.landing {
            Self::landing(tempo, beats, rate, tempo.sample_at(beats[0], rate), true)
        } else {
            region
        }
    }

    /// The loop for a playhead that the callback landed on `beat`. It had `reached` the other
    /// beat before a passed loop end took it back.
    pub fn at_beat(tempo: &TempoMap, beats: [f64; 2], rate: u32, beat: f64, reached: f64) -> Self {
        let wrapped = reached - beat > (beats[1] - beats[0]) * 0.5;
        Self::landing(tempo, beats, rate, tempo.sample_at(beat, rate), wrapped)
    }

    fn landing(tempo: &TempoMap, beats: [f64; 2], rate: u32, sample: f64, wrapped: bool) -> Self {
        let [start, end] = beats.map(|beat| tempo.sample_at(beat, rate));
        let first = start.round() as u64;
        // The engine carries the fraction of a sample through the seam in the same way.
        let until = |sample: f64| {
            let frame = sample.round();
            (end - (sample - frame) - frame).round().max(0.0) as u64
        };
        Self {
            landing: sample.round() as u64,
            remaining: until(sample),
            start: first,
            frames: until(start).max(1),
            wrapped,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        self.frames > 0
            && [self.landing, self.start]
                .into_iter()
                .zip([self.remaining, self.frames])
                .all(|(start, frames)| start.checked_add(frames).is_some())
    }
}

#[derive(Clone, Copy)]
struct Epoch {
    passes: Passes,
    /// The lap that plays on the first frame.
    lap: u64,
    /// Whether that lap starts there.
    opens: bool,
    edit: Option<Tempo>,
}

#[derive(Clone, Copy)]
struct Tempo {
    bpm: f64,
    /// The beat that a passed loop end took the playhead back from.
    left: Option<f64>,
}

/// The laps of a take over a loop. Beats before the first edit come from the opening tempo map.
#[derive(Clone)]
pub struct LoopClock {
    rate: u32,
    epochs: Vec<Epoch>,
    /// The edits before the take's first frame.
    count_in: Vec<ProjectTempo>,
}

impl LoopClock {
    pub(crate) fn new(passes: Passes, rate: u32) -> Self {
        Self {
            rate,
            epochs: vec![Epoch {
                passes,
                lap: 0,
                opens: true,
                edit: None,
            }],
            count_in: Vec::new(),
        }
    }

    /// The beats of an edited count-in, after `opening` led it in.
    pub(crate) fn lead_in(&self, opening: &TempoMap) -> Option<LeadIn> {
        let mut lead_in = LeadIn::new(opening, self.count_in.first()?.frame, self.rate);
        for change in &self.count_in {
            lead_in.edit(change);
        }
        Some(lead_in)
    }

    /// The transport's laps in a take over the song loop.
    pub fn over_project_loop(span: RecordingSpan, rate: u32) -> Option<Self> {
        span.project_loop?;
        let begin = span.punch_in.unwrap_or(span.start);
        let passes = Passes::new(begin, span.loop_frames, span.project_loop, false);
        Some(Self::new(passes, rate))
    }

    pub(crate) fn from_journal<'a>(
        config: &RecordingConfig,
        changes: impl Iterator<Item = &'a ProjectTempo>,
    ) -> Result<Self, RecordingError> {
        let mut clock = Self::new(config.midi_passes(), config.sample_rate);
        for change in changes {
            clock.edit(change)?;
        }
        Ok(clock)
    }

    pub(crate) fn edited(&self) -> bool {
        self.epochs.len() > 1
    }

    pub fn edit(&mut self, change: &ProjectTempo) -> Result<(), RecordingError> {
        let region = change
            .region
            .filter(LoopRegion::valid)
            .ok_or(RecordingError::Data("project tempo loop"))?;
        let frame = change.frame;
        let last = self.epochs.last().expect("the opening laps");
        if frame < last.passes.begin() {
            return Err(RecordingError::Data("project tempo order"));
        }
        if change.count_in.is_some() {
            self.count_in.push(*change);
        }
        let left = if change.held {
            change.beat
        } else {
            self.linear(change.bpm, self.position(frame))
        };
        let replaced = (last.edit.is_some() && last.passes.begin() == frame)
            .then(|| self.epochs.pop().expect("the replaced edit"));
        let lap = self.lap_at(frame);
        let opens = self.lap_start(lap) == Some(frame);
        // A lap that an earlier edit opened on this frame stays open.
        let opened = replaced.and_then(|epoch| epoch.edit).and_then(|edit| {
            let left = edit.left?;
            Some(if change.held {
                left
            } else {
                left * change.bpm / edit.bpm
            })
        });
        let wrapped = !opens && (region.wrapped || opened.is_some());
        self.epochs.push(Epoch {
            passes: Passes::landing(frame, region),
            lap: lap + u64::from(wrapped),
            opens: opens || wrapped,
            edit: Some(Tempo {
                bpm: change.bpm,
                left: wrapped.then_some(opened.unwrap_or(left)),
            }),
        });
        Ok(())
    }

    fn linear(&self, bpm: f64, position: u64) -> f64 {
        position as f64 * bpm / (60.0 * f64::from(self.rate))
    }

    fn epoch_at(&self, frame: u64) -> &Epoch {
        let next = (self.epochs).partition_point(|epoch| epoch.passes.begin() <= frame);
        &self.epochs[next.saturating_sub(1)]
    }

    pub fn lap_at(&self, frame: u64) -> u64 {
        let epoch = self.epoch_at(frame);
        epoch.lap + epoch.passes.pass_at(frame)
    }

    pub(crate) fn lap_start(&self, lap: u64) -> Option<u64> {
        (self.epochs.iter().rev()).find_map(|epoch| {
            if lap == epoch.lap && epoch.opens {
                Some(epoch.passes.begin())
            } else {
                epoch
                    .passes
                    .capture_start(lap.checked_sub(epoch.lap).filter(|&n| n > 0)?)
            }
        })
    }

    /// The transport position of a capture frame, in frames of the tempo that plays there.
    pub fn position(&self, frame: u64) -> u64 {
        let passes = &self.epoch_at(frame).passes;
        let pass = passes.pass_at(frame);
        let start = passes.capture_start(pass).unwrap_or(frame);
        passes.arrangement_start(pass) + frame.saturating_sub(start)
    }

    pub(crate) fn lap_position(&self, lap: u64) -> Option<u64> {
        Some(self.position(self.lap_start(lap)?))
    }

    fn beat_from(&self, opening: &TempoMap, frame: u64, after: u64) -> f64 {
        let position = self.position(frame) + after;
        match self.epoch_at(frame).edit {
            Some(tempo) => self.linear(tempo.bpm, position),
            None => opening.frame_to_beat(position, self.rate),
        }
    }

    /// The beat of a capture frame. Before the take, the opening map runs back from its start.
    pub fn beat(&self, opening: &TempoMap, frame: u64) -> f64 {
        if frame < self.epochs[0].passes.begin() {
            return opening.frame_to_beat(frame, self.rate);
        }
        self.beat_from(opening, frame, 0)
    }

    /// The beat that the playhead has reached when `frame` arrives, before any wrap there.
    pub fn reached(&self, opening: &TempoMap, frame: u64) -> f64 {
        let epoch = self.epoch_at(frame);
        if epoch.passes.begin() == frame {
            match epoch.edit {
                Some(Tempo {
                    left: Some(left), ..
                }) => return left,
                Some(_) if !epoch.opens => return self.beat(opening, frame),
                _ => {}
            }
        }
        match frame.checked_sub(1) {
            Some(last) if last >= self.epochs[0].passes.begin() => self.beat_from(opening, last, 1),
            _ => self.beat(opening, frame),
        }
    }

    pub fn bpm(&self, opening: &TempoMap, frame: u64) -> f64 {
        match self.epoch_at(frame).edit {
            Some(tempo) => tempo.bpm,
            None => opening.clock_bpm(self.beat(opening, frame)),
        }
    }

    /// The frames in `frames` where a slower tempo takes the playhead back within a lap, with
    /// the beat it leaves and the one it lands on.
    fn returns<'a>(
        &'a self,
        opening: &'a TempoMap,
        frames: Range<u64>,
    ) -> impl Iterator<Item = (u64, f64, f64)> + 'a {
        self.epochs[1..].iter().filter_map(move |epoch| {
            let frame = epoch.passes.begin();
            if epoch.opens || !frames.contains(&frame) || frame == 0 {
                return None;
            }
            let (left, landed) = (
                self.beat_from(opening, frame - 1, 1),
                self.beat(opening, frame),
            );
            (landed < left - 1e-9).then_some((frame, left, landed))
        })
    }

    /// Every place in `frames` where the playhead goes back, at a wrap or a slower tempo.
    pub fn jumps(&self, opening: &TempoMap, frames: Range<u64>) -> Vec<(u64, f64, f64)> {
        let mut jumps = self.returns(opening, frames.clone()).collect::<Vec<_>>();
        if let Some(last) = frames.end.checked_sub(1).filter(|_| !frames.is_empty()) {
            for lap in self.lap_at(frames.start)..=self.lap_at(last) {
                if let Some(start) = self.lap_start(lap).filter(|start| frames.contains(start))
                    && lap > 0
                {
                    let (left, landed) = (self.reached(opening, start), self.beat(opening, start));
                    jumps.push((start, left, landed));
                }
            }
        }
        jumps.sort_by_key(|jump| jump.0);
        jumps
    }

    /// The beats that a Session slot plays in `frames`. Its own counter runs on where the
    /// playhead jumps.
    pub(crate) fn played_beats(&self, opening: &TempoMap, frames: Range<u64>) -> f64 {
        let mut played = 0.0;
        let mut frame = frames.start;
        while frame < frames.end {
            let epoch = (self.epochs).partition_point(|epoch| epoch.passes.begin() <= frame);
            let until = [
                self.lap_start(self.lap_at(frame) + 1),
                self.epochs.get(epoch).map(|epoch| epoch.passes.begin()),
            ];
            let end = (until.into_iter().flatten())
                .filter(|&end| end > frame)
                .fold(frames.end, u64::min);
            played += self.beat_from(opening, end - 1, 1) - self.beat(opening, frame);
            frame = end;
        }
        played
    }

    /// What a Session slot launched on frame `launch` plays in each lap of `frames`.
    pub fn slot_spans(
        &self,
        opening: &TempoMap,
        launch: u64,
        frames: Range<u64>,
        capture: Option<ndms_midi::SlotCapture>,
    ) -> Result<Vec<(SessionSpan, Range<u64>)>, RecordingError> {
        let spans = self.laps(frames.end)?.into_iter().filter_map(|lap| {
            let played = lap.start.max(frames.start)..lap.end;
            if played.is_empty() {
                return None;
            }
            let start_beat = self.beat(opening, played.start);
            let end_beat = self.reached(opening, played.end);
            let beats = |frames| self.played_beats(opening, frames);
            let span = SessionSpan {
                start_beat,
                end_beat: if end_beat > start_beat {
                    end_beat
                } else {
                    // A slower tempo took the playhead back past the start.
                    start_beat + beats(played.clone())
                },
                phase: capture.map_or(0.0, |capture| capture.phase()) + beats(launch..played.start),
                gain: capture.map_or(1.0, |capture| capture.gain()),
            };
            Some((span, played))
        });
        Ok(spans.collect())
    }

    /// The laps that `end` cuts, as capture frames.
    pub(crate) fn laps(&self, end: u64) -> Result<Vec<Range<u64>>, RecordingError> {
        let count = self.lap_at(end.saturating_sub(1)) + 1;
        if count > MAX_TAKES as u64 {
            return Err(RecordingError::TakeSize);
        }
        (0..count)
            .map(|lap| {
                let start = self.lap_start(lap).ok_or(RecordingError::TakeSize)?;
                let until = self.lap_start(lap + 1).map_or(end, |until| until.min(end));
                Ok(start..until.max(start))
            })
            .collect()
    }

    /// A capture frame on the unrolled laps. Every lap gets one more frame than it plays, so
    /// that its end and the next start keep their own beats.
    pub fn unrolled(&self, frame: u64) -> Option<TakeFrame> {
        let begin = self.epochs[0].passes.begin();
        let lap = self.lap_at(frame);
        let index = usize::try_from(lap).ok().filter(|_| frame >= begin)?;
        let start = self.lap_start(lap)?;
        Some(TakeFrame {
            index: Some(index).filter(|index| *index < MAX_TAKES)?,
            start: start + lap,
            frame: frame + lap,
            remaining: self.lap_start(lap + 1).map_or(u64::MAX, |end| end - frame),
        })
    }

    fn lap_of_unrolled(&self, frame: u64) -> u64 {
        let (mut first, mut last) = (0, self.lap_at(frame));
        while first < last {
            let lap = last - (last - first) / 2;
            if (self.lap_start(lap)).is_some_and(|start| start + lap <= frame) {
                first = lap;
            } else {
                last = lap - 1;
            }
        }
        first
    }

    /// The beat of a frame that `unrolled` returned, or of the end of its lap.
    pub fn unrolled_beat(&self, opening: &TempoMap, frame: u64) -> f64 {
        let lap = self.lap_of_unrolled(frame);
        let frame = frame - lap;
        if self.lap_start(lap + 1) == Some(frame) {
            self.reached(opening, frame)
        } else {
            self.beat(opening, frame)
        }
    }

    /// The last beat that sounds before the unrolled `end` of a lap.
    pub(crate) fn unrolled_end(&self, opening: &TempoMap, end: u64) -> f64 {
        let frame = end - self.lap_of_unrolled(end);
        let epoch = self.epoch_at(frame);
        let wrapped = epoch.passes.begin() == frame && epoch.edit.is_some_and(|t| t.left.is_some());
        match frame.checked_sub(1).filter(|_| wrapped) {
            Some(last) => self.beat_from(opening, last, 1),
            None => self.unrolled_beat(opening, end),
        }
    }

    /// `returns` on the unrolled laps, up to the end of a cut lap.
    pub(crate) fn unrolled_returns<'a>(
        &'a self,
        opening: &'a TempoMap,
    ) -> impl Iterator<Item = (u64, f64, f64)> + 'a {
        self.returns(opening, 0..u64::MAX)
            .map(|(frame, left, landed)| (frame + self.lap_at(frame), left, landed))
    }
}
