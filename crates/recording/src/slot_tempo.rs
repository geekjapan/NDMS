// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2: setBpm moves the playhead to the beat of its sample (core/Transport.h 47-59), while
// a Session slot counts its own beats (render/RenderSessionAndMonitor.cpp 222-247).

use ndms_session::{SessionTakeKind, SessionTakePlan};
use ndms_transport::{LoopedTempo, TempoMap};

use crate::spool::Event;
use crate::{ProjectTempo, RecordingError, SessionTempoAnchor};

/// The tempos that a Session slot take records through. Frames count from the plan's transport
/// position, whatever the edits do to the playhead.
pub struct SlotTempo {
    pub(crate) opening: LoopedTempo,
    rate: u32,
    pub(crate) playhead: Vec<SessionTempoAnchor>,
    /// The same clocks on the slot's own counter, which no edit moves.
    pub(crate) slot: Vec<SessionTempoAnchor>,
}

impl SlotTempo {
    /// The clocks of a take in a song that does not loop.
    pub fn new(opening: TempoMap, rate: u32) -> Self {
        Self::running(LoopedTempo::new(opening, rate, None, 0), rate)
    }

    fn running(opening: LoopedTempo, rate: u32) -> Self {
        Self {
            opening,
            rate,
            playhead: Vec::new(),
            slot: Vec::new(),
        }
    }

    /// The clocks of a finished journal. `project` is the tempo of a take that no edit reached.
    pub(crate) fn recorded(
        project: TempoMap,
        events: &[Event],
        plan: &SessionTakePlan,
    ) -> Result<Self, RecordingError> {
        let mut changes = (events.iter())
            .filter_map(|event| match event {
                Event::ProjectTempo(change) => Some(*change),
                _ => None,
            })
            .peekable();
        let opening = match changes.peek().and_then(|change| change.previous) {
            Some(bpm) => TempoMap::constant(bpm)?,
            None => project,
        };
        let mut tempo = Self::running(plan.running_tempo(opening), plan.rate);
        for change in changes {
            let frame = change.frame.saturating_sub(plan.count_in_frames);
            tempo.edit(ProjectTempo { frame, ..change });
        }
        Ok(tempo)
    }

    /// Continue on an edited project tempo from its frame.
    pub fn edit(&mut self, change: ProjectTempo) {
        if self.slot.is_empty()
            && let Some(bpm) = change.previous
        {
            let start = SessionTempoAnchor {
                frame: 0,
                beat: 0.0,
                bpm,
            };
            self.playhead.push(start);
            self.slot.push(start);
        }
        let (frame, bpm) = (change.frame, change.bpm);
        let beat = self.played_beat(frame);
        self.slot.push(SessionTempoAnchor { frame, beat, bpm });
        self.playhead.push(SessionTempoAnchor {
            beat: change.beat,
            ..self.slot[self.slot.len() - 1]
        });
    }

    pub fn playhead_beat(&self, frame: u64) -> f64 {
        SessionTempoAnchor::beat_at_frame(&self.playhead, frame, self.rate, self.opening.map())
    }

    /// The beat that the slot's own counter gives a frame, from the beat that the take opened on.
    fn played_beat(&self, frame: u64) -> f64 {
        if self.slot.is_empty() {
            return self.opening.beat(frame);
        }
        SessionTempoAnchor::beat_at_frame(&self.slot, frame, self.rate, self.opening.map())
    }

    /// The frame at which the slot's own counter reaches `beat`.
    pub(crate) fn played_frame(&self, beat: f64) -> u64 {
        match self.slot.iter().rfind(|anchor| anchor.beat <= beat) {
            Some(anchor) => anchor.frame + self.frames(beat - anchor.beat, anchor.bpm),
            None => self.opening.frame(beat),
        }
    }

    /// The beats that a take has recorded at `frame`. Audio is measured at the last tempo.
    pub fn beats(&self, plan: &SessionTakePlan, frame: u64) -> f64 {
        match (plan.kind, self.slot.last()) {
            (SessionTakeKind::Audio, Some(last)) => {
                let frames = frame.saturating_sub(plan.start_frame);
                frames as f64 * last.bpm / (60.0 * f64::from(self.rate))
            }
            (_, None) => plan.recorded_beats(&self.opening, frame),
            _ => (self.played_beat(frame) - plan.start_beat).max(0.0),
        }
    }

    /// The slot length of a take that stopped at `stop`.
    pub fn length(&self, plan: &SessionTakePlan, stop: u64) -> Option<f64> {
        plan.recorded_length(self.beats(plan, stop), stop)
    }

    /// Where a take of a fixed length ends. MIDI counts the beats that its slot played, and audio
    /// the beats from its start to the playhead.
    pub fn stop_frame(&self, plan: &SessionTakePlan) -> Option<u64> {
        let end = plan.start_beat + plan.fixed_length()?;
        let clock = match plan.kind {
            SessionTakeKind::Audio => &self.playhead,
            SessionTakeKind::Midi => &self.slot,
        };
        let Some(last) = clock.last() else {
            return plan.stop_frame;
        };
        Some(last.frame + self.frames((end - last.beat).max(0.0), last.bpm))
    }

    fn frames(&self, beats: f64, bpm: f64) -> u64 {
        (beats * 60.0 * f64::from(self.rate) / bpm).round() as u64
    }
}
