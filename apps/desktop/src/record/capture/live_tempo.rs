// SPDX-License-Identifier: AGPL-3.0-only
// A project tempo changed under a running take, after Nota ea4778c2's EngineTransport::setBpm.

use ndms_recording::{ProjectTempo, SessionTempoAnchor};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;

use super::super::Origin;
use super::slot_tempo::SlotClock;
use super::{Capture, GraphStamp};

/// A project revision whose tempo the take has not reached yet.
struct Edit {
    stamp: GraphStamp,
    previous: Option<f64>,
    bpm: f64,
    held: bool,
}

#[derive(Default)]
pub(super) struct LiveTempo {
    edits: Vec<Edit>,
    /// The tempo map that led until the first edit.
    opening: Option<TempoMap>,
    /// The output may still play an older graph than the project's newest revision.
    pub(super) followed: bool,
    /// The tempo of the graph that plays since the last edit was reached.
    pub(super) played: Option<f64>,
    /// The clock of a Session slot take, which opens no Session pass.
    pub(super) slot: Option<SlotClock>,
}

fn stamp(session: &ProjectSession) -> GraphStamp {
    let stamp = session.stamp();
    GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    }
}

impl Capture {
    /// Whether the take can continue through a project tempo edit. Punch and loop lengths are
    /// fixed in samples when a take starts.
    pub(in crate::record) fn takes_tempo(&self, project: &ProjectSession) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        !self.stopping()
            && self.report.problem.is_none()
            && !self.starting()
            && !session.incomplete
            && session.wraps.is_empty()
            && self.linear()
            && project.document().manifest()["transport"]["loopOn"] != true
    }

    fn starting(&self) -> bool {
        self.count_in_waiting
            || self.rolling_waiting()
            || self
                .session
                .as_ref()
                .is_some_and(|session| session.waiting_for_snapshot)
    }

    fn linear(&self) -> bool {
        self.span.punch_in.is_none()
            && self.span.punch_out.is_none()
            && self.span.loop_frames.is_none()
            && self.span.project_loop.is_none()
    }

    /// Whether a tempo set now starts with the take instead of after it.
    pub(in crate::record) fn tempo_waits_for_start(&self) -> bool {
        self.starting() && self.linear() && !self.stopping()
    }

    /// Whether the output plays this take, so that a tempo starts with its graph.
    pub(in crate::record) fn follows_graph(&self) -> bool {
        self.is_session()
            || self.rolling()
            || self.owns_count_in_transport()
            || self.bus.is_some()
            || self.tempo.slot.is_some()
    }

    /// Continue the take on the project's edited tempo. `before` is the map that led until now.
    pub(in crate::record) fn follow_tempo(
        &mut self,
        project: &ProjectSession,
        before: TempoMap,
        loss: Option<u64>,
    ) {
        let mut origin = Origin::from_session(project);
        origin.parameters = std::mem::take(&mut self.origin.parameters);
        self.origin = origin;
        let stamp = stamp(project);
        let bpm = project.document().manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap_or(120.0);
        self.tempo.followed = true;
        self.tempo.edits.push(Edit {
            stamp,
            previous: (!before.has_tempo_lane()).then(|| before.bpm_at(0.0)),
            bpm,
            held: project.tempo_overridden(),
        });
        self.tempo.opening.get_or_insert(before);
        if self.follows_graph() {
            if !self.is_session()
                && let Some(session) = &mut self.session
                && let Some(loss) = loss
            {
                session.initial_loss = loss;
            }
        } else {
            // No output renders this take. Its input clock changes tempo now, at the sample that
            // it has reached. A tempo held over the lane keeps the beat instead.
            let frame = self.current_frame();
            let mut beat = self.beat_at(frame);
            if !project.tempo_overridden() {
                beat *= bpm / self.bpm_at(frame);
            }
            self.reach_tempo(stamp, frame, beat, bpm);
        }
    }

    /// The revisions the output may play while this take follows a tempo edit.
    pub(in crate::record) fn tempo_graphs(&self) -> Option<(u64, GraphStamp)> {
        let first = self.session.as_ref()?.stamp.revision;
        self.tempo.followed.then(|| {
            let ndms_session::Stamp {
                generation,
                revision,
            } = self.origin.stamp;
            let newest = GraphStamp {
                generation,
                revision,
            };
            (first, newest)
        })
    }

    pub(in crate::record) fn awaits_tempo(&self) -> bool {
        !self.tempo.edits.is_empty()
    }

    /// End the take, as any recorded problem does.
    pub(in crate::record) fn tempo_failed(&mut self) {
        self.report.problem.get_or_insert_with(|| {
            "The new tempo could not start playing. Recorded data was retained.".into()
        });
    }

    /// The map before the first tempo edit, and the clocks that replaced it.
    pub(super) fn clock<'a>(
        &'a self,
        project: &'a TempoMap,
    ) -> (&'a TempoMap, &'a [SessionTempoAnchor]) {
        let tempo = self.tempo.opening.as_ref().unwrap_or(project);
        let anchors = match &self.session {
            Some(session) if self.tempo.played.is_some() || !tempo.has_tempo_lane() => {
                &session.clock[..]
            }
            _ => &[],
        };
        (tempo, anchors)
    }

    /// The beat of a take sample, which precedes the take during its count-in.
    pub(super) fn beat_at_sample(&self, sample: i128, project: &TempoMap) -> f64 {
        if self.tempo.opening.is_none() {
            return project.beat_at_sample(sample as f64, self.rate);
        }
        let (tempo, anchors) = self.clock(project);
        match u64::try_from(sample) {
            Ok(frame) if anchors.first().is_some_and(|first| first.frame <= frame) => {
                SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo)
            }
            _ => tempo.beat_at_sample(sample as f64, self.rate),
        }
    }

    fn bpm_at(&self, frame: u64) -> f64 {
        let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
        let (tempo, anchors) = self.clock(opening);
        let index = anchors.partition_point(|anchor| anchor.frame <= frame);
        match index.checked_sub(1) {
            Some(index) => anchors[index].bpm,
            None => tempo.bpm_at(self.beat_at(frame)),
        }
    }

    /// The beats that the playhead left and landed on where a slower tempo took it back.
    pub(in crate::record) fn returns(&self, after: u64, until: u64) -> Vec<(f64, f64)> {
        let anchors = match &self.session {
            Some(session) if self.tempo.played.is_some() => &session.clock[..],
            _ => &[],
        };
        SessionTempoAnchor::returns(anchors, after.saturating_add(1)..=until, self.rate)
            .map(|(_, left, landed)| (left, landed))
            .collect()
    }

    fn beat_at(&self, frame: u64) -> f64 {
        let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
        let (tempo, anchors) = self.clock(opening);
        SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo)
    }

    /// The callback changed graphs at `frame` of the take. Unplayed older edits fold into `next`.
    pub(super) fn reach_tempo(&mut self, next: GraphStamp, frame: u64, beat: f64, bpm: f64) {
        self.tempo.played = Some(bpm);
        if self.stop.is_some_and(|(stop, _)| frame >= stop) {
            return;
        }
        let count = self
            .tempo
            .edits
            .partition_point(|edit| edit.stamp.revision <= next.revision);
        let reached = self.tempo.edits.drain(..count).collect::<Vec<_>>();
        self.write_tempo(&reached, frame, beat, bpm);
    }

    /// The project already carries tempos that the take ended before playing.
    pub(super) fn finish_tempo(&mut self, end: u64) {
        let edits = std::mem::take(&mut self.tempo.edits);
        if let Some(last) = edits.last() {
            let beat = match &self.tempo.slot {
                Some(slot) => slot.beat(end),
                None => self.beat_at(end),
            };
            self.write_tempo(&edits, end, beat, last.bpm);
        }
    }

    fn write_tempo(&mut self, edits: &[Edit], frame: u64, beat: f64, bpm: f64) {
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return;
        };
        let change = ProjectTempo {
            frame,
            beat,
            bpm,
            previous: first.previous,
            held: last.held,
            region: None,
        };
        if self.tempo.slot.is_some() {
            self.write_slot_tempo(change);
            return;
        }
        let exclusive = self.performance_only();
        let Some(session) = &mut self.session else {
            return;
        };
        if !session.sink.project_tempo(session.stamp.generation, change) {
            session.invalidate();
            if exclusive {
                self.report.problem = Some("The new tempo could not be recorded.".into());
            }
            return;
        }
        if first.previous.is_none() {
            // The lane still maps every frame before its first override.
            session.clock.clear();
        }
        session.clock.push(SessionTempoAnchor { frame, beat, bpm });
    }
}
