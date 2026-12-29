// SPDX-License-Identifier: AGPL-3.0-only
// A project tempo changed under a running Session slot take, after Nota ea4778c2. MIDI counts the
// beats that its slot played and audio is measured at the last tempo (EngineRecordingAudio.cpp
// 255-281, EngineSessionScenes.cpp 389-414).

use ndms_realtime::{SessionTempo, Snapshot};
use ndms_recording::{ProjectTempo, SlotTempo};
use ndms_session::{ProjectSession, SessionTakeKind, SessionTakePlan};
use ndms_transport::TempoMap;

use super::{Capture, GraphStamp};

/// The transport clock of a slot take since its first tempo edit.
pub(super) struct SlotClock {
    tempo: SlotTempo,
    /// Capture frames ahead of the transport, which the count-in played first.
    lead: u64,
    /// Transport frames of the take ahead of the playhead, modulo 2^64.
    shift: u64,
    /// The end of a fixed length while the callback has yet to reach an edit.
    end: Option<u64>,
    /// The revision of the newest edit, and the events that were lost before it.
    revision: u64,
    loss: Option<u64>,
}

impl SlotClock {
    /// The playhead's beat at a capture frame.
    pub(super) fn beat(&self, frame: u64) -> f64 {
        self.tempo.playhead_beat(frame.saturating_sub(self.lead))
    }
}

impl Capture {
    /// Whether this slot take can continue through a project tempo edit.
    pub(in crate::record) fn slot_takes_tempo(&self, project: &ProjectSession) -> bool {
        // The inputs drop what follows a fixed end, so an edit that close waits for the landing.
        let margin = u64::from(self.rate) / 10;
        !self.stopping()
            && self.report.problem.is_none()
            && !self.before_start()
            && (self.span.punch_out).is_none_or(|end| self.now.saturating_add(margin) < end)
            && project.document().manifest()["transport"]["loopOn"] != true
    }

    /// Continue the slot take on the project's edited tempo. `before` is the map that led.
    pub(in crate::record) fn slot_follows_tempo(
        &mut self,
        plan: &mut SessionTakePlan,
        project: &ProjectSession,
        before: &TempoMap,
        loss: Option<u64>,
    ) {
        plan.stamp = project.stamp();
        let slot = self.tempo.slot.get_or_insert_with(|| SlotClock {
            tempo: SlotTempo::new(before.clone(), plan.rate),
            lead: plan.count_in_frames,
            shift: 0,
            end: None,
            revision: 0,
            loss: None,
        });
        (slot.revision, slot.loss) = (plan.stamp.revision, loss);
        // `tick` ends the take where its length ends at the new tempo.
        self.recorder.open_end();
        slot.end = self.span.punch_out.take().or(slot.end);
        self.follow_tempo(project, before.clone(), None);
    }

    /// The callback started to play the graph `next` at a transport frame of its old graph.
    pub(in crate::record) fn slot_tempo_event(
        &mut self,
        plan: &mut SessionTakePlan,
        next: GraphStamp,
        frame: u64,
        clock: SessionTempo,
    ) {
        let Some(slot) = &mut self.tempo.slot else {
            return;
        };
        let frame = frame.wrapping_add(slot.shift);
        slot.shift = frame.wrapping_sub(clock.frame);
        let frame = frame.saturating_add(slot.lead);
        if let Some(end) = slot.end.filter(|&end| end <= frame) {
            // The take had its length before the new tempo played.
            self.stop_at(end);
        }
        self.reach_tempo(next, frame, clock.beat(), clock.bpm(), None);
        if self.stopping() {
            return;
        }
        let awaits = self.awaits_tempo();
        let slot = self.tempo.slot.as_mut().expect("a slot tempo clock");
        plan.stop_frame = slot.tempo.stop_frame(plan);
        let end = plan.stop_frame.map(|end| end.saturating_add(slot.lead));
        // A later edit that has not played yet still moves the end.
        (slot.end, self.span.punch_out) = if awaits { (end, None) } else { (None, end) };
    }

    pub(super) fn write_slot_tempo(&mut self, change: ProjectTempo) {
        let Some(slot) = &mut self.tempo.slot else {
            return;
        };
        if self.recorder.project_tempo(change).is_err() {
            self.report
                .problem
                .get_or_insert_with(|| "The new tempo could not be recorded.".into());
            return;
        }
        slot.tempo.edit(ProjectTempo {
            frame: change.frame.saturating_sub(slot.lead),
            ..change
        });
    }

    /// The exclusive end of a fixed length, wherever the take is in a tempo edit.
    pub(super) fn fixed_end(&self) -> Option<u64> {
        let slot = self.tempo.slot.as_ref();
        self.span.punch_out.or(slot.and_then(|slot| slot.end))
    }

    /// End the take if the callback's events were lost before it reached an edit.
    pub(in crate::record) fn slot_tempo_loss(&mut self, loss: Option<u64>) {
        if self.awaits_tempo()
            && !self.stopping()
            && (self.tempo.slot.as_ref()).is_some_and(|slot| slot.loss != loss)
        {
            self.tempo_failed();
        }
    }

    /// The transport frame that this take has reached, or None once playback left its clock.
    /// `frame` is the output's frame with song loops added back. The take stays at `reached` until
    /// the callback plays the newest tempo.
    pub(in crate::record) fn slot_position(
        &self,
        project: &ProjectSession,
        clock: &Snapshot,
        frame: u64,
        reached: u64,
    ) -> Option<u64> {
        let slot = self.tempo.slot.as_ref();
        if slot.is_some_and(|slot| self.awaits_tempo() || clock.stamp.revision < slot.revision) {
            return Some(reached);
        }
        let map = project.playback_tempo().ok()?;
        let beat = map.frame_to_beat(clock.position, clock.sample_rate);
        let shift = slot.map_or(0, |slot| slot.shift);
        ((clock.session_beat - beat).abs() <= 1e-4).then(|| frame.wrapping_add(shift))
    }

    /// The beats that a slot take has recorded at a capture sample.
    pub(in crate::record) fn slot_beats(
        &self,
        plan: &SessionTakePlan,
        project: &TempoMap,
        sample: i128,
    ) -> f64 {
        let frame = (sample - i128::from(plan.count_in_frames)).max(plan.start_frame.into());
        match &self.tempo.slot {
            Some(slot) => slot.tempo.beats(plan, frame as u64),
            None => (project.beat_at_sample(frame as f64, plan.rate) - plan.start_beat).max(0.0),
        }
    }

    /// The length that the slot would land with at a capture frame.
    pub(in crate::record) fn slot_length(
        &self,
        plan: &SessionTakePlan,
        project: &TempoMap,
        now: u64,
    ) -> Option<f64> {
        let stop = now.saturating_sub(plan.count_in_frames);
        match &self.tempo.slot {
            Some(slot) => slot.tempo.length(plan, stop),
            None => plan.clip_length(project, stop),
        }
    }

    /// The own counter of a MIDI slot whose playhead a tempo edit moved.
    pub(in crate::record) fn slot_counter(&self, plan: &SessionTakePlan) -> Option<f64> {
        let slot = self.tempo.slot.as_ref()?;
        let now = self.now.saturating_sub(plan.count_in_frames);
        (plan.kind == SessionTakeKind::Midi)
            .then(|| slot.tempo.beats(plan, now.max(plan.start_frame)))
    }
}
