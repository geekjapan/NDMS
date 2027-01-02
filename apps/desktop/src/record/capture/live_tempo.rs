// SPDX-License-Identifier: AGPL-3.0-only
// A project tempo changed under a running take, after Nota ea4778c2's EngineTransport::setBpm.

use std::sync::Arc;

use ndms_realtime::CountInClock;
use ndms_recording::{
    LaneLead, LeadIn, LoopClock, LoopRegion, ProjectTempo, SessionTempoAnchor, TempoLane,
};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;

use super::slot_tempo::SlotClock;
use super::{Capture, GraphStamp};

/// A project revision whose tempo the take has not reached yet.
struct Edit {
    stamp: GraphStamp,
    previous: Option<f64>,
    bpm: f64,
    held: bool,
    lane: Option<TempoLane>,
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
    /// Whether a non-count-in project edit has already anchored `session.clock`.
    anchored: bool,
    /// The clock of a Session slot take, which opens no Session pass.
    pub(super) slot: Option<SlotClock>,
    /// The song loop of an edited take that records over it.
    laps: Option<Laps>,
    punch: Option<PunchOut>,
    /// The beats of a count-in that changed tempo.
    lead_in: Option<LeadIn>,
    /// The edits made during the count-in, and those of them that the callback reported.
    count_in_edits: usize,
    count_in_changes: usize,
}

/// The punch-out of an edited take. It stays on its beat.
struct PunchOut {
    beat: f64,
    /// Its frame while the callback has yet to reach an edit.
    end: Option<u64>,
}

struct Laps {
    clock: LoopClock,
    beats: [f64; 2],
}

fn stamp(session: &ProjectSession) -> GraphStamp {
    let stamp = session.stamp();
    GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    }
}

impl Capture {
    /// Whether the take can continue through a project tempo edit. The lengths of loop takes are
    /// fixed in samples when a take starts.
    pub(in crate::record) fn takes_tempo(&self, project: &ProjectSession) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        !self.stopping()
            && self.report.problem.is_none()
            && !self.starting()
            && !session.incomplete
            && (!self.rolling() || self.recorder.rolling_ready())
            && self.can_move_end()
            && self.follows_laps(project)
    }

    /// Whether the laps of the song loop, if any, can take another tempo. The output reports
    /// every wrap to a Session pass. The engine starts no scene tempo beside a loop.
    fn follows_laps(&self, project: &ProjectSession) -> bool {
        let transport = &project.document().manifest()["transport"];
        let looped = transport["loopOn"] == true;
        match &self.span.project_loop {
            Some(_) => {
                looped
                    && self.span.punch_in.is_none()
                    && self.span.punch_out.is_none()
                    && (self.is_session() || !self.follows_graph())
            }
            None => self.span.loop_frames.is_none() && !looped,
        }
    }

    fn starting(&self) -> bool {
        (self.count_in_waiting
            || self.rolling_waiting()
            || self
                .session
                .as_ref()
                .is_some_and(|session| session.waiting_for_snapshot))
            && !self.counts_in()
            || self.awaits_punch_in()
    }

    /// Whether the take has yet to reach its punch-in. Input before it is not kept, so a tempo
    /// that moved the point back would lose frames.
    fn awaits_punch_in(&self) -> bool {
        self.span.loop_frames.is_none() && self.span.project_loop.is_none() && self.awaiting_punch()
    }

    /// Whether a fixed end is far enough away to move. The inputs drop what follows it.
    pub(super) fn can_move_end(&self) -> bool {
        let margin = u64::from(self.rate) / 10;
        (self.span.punch_out).is_none_or(|end| self.now.saturating_add(margin) < end)
    }

    /// Whether the callback counts this take in and can change the speed of the clicks.
    fn counts_in(&self) -> bool {
        self.span.punch_in.is_none()
            && self.span.punch_out.is_none()
            && self.tempo.count_in_edits < CountInClock::CHANGES
            && self
                .count_in
                .as_ref()
                .is_some_and(|plan| plan.frames > 0 && plan.count_in().started())
    }

    /// Whether a tempo set now starts with the take instead of after it.
    pub(in crate::record) fn tempo_waits_for_start(&self) -> bool {
        self.starting()
            && (self.span.loop_frames.is_none() || self.span.project_loop.is_some())
            && !self.stopping()
    }

    /// Whether the output plays this take, so that a tempo starts with its graph.
    pub(in crate::record) fn follows_graph(&self) -> bool {
        self.is_session()
            || self.rolling()
            || self.owns_count_in_transport()
            || self.bus.is_some()
            || self.tempo.slot.is_some()
    }

    /// Whether the take records what the project plays, and not an input.
    pub(in crate::record) fn records_playback(&self) -> bool {
        self.bus.is_some()
    }

    /// Whether a hand-set tempo writes to the master Tempo lane instead of changing the flat BPM.
    /// In Nota, only a running Arrangement take turns automation recording on
    /// (`EngineRecordingMidi.cpp:402-407`). Count-in and Session slot takes keep flat/held BPM.
    pub(in crate::record) fn writes_tempo_lane(&self) -> bool {
        self.tempo.slot.is_none() && !self.count_in_waiting
    }

    /// The beat at the take's current input frame.
    pub(in crate::record) fn live_beat(&self, project: &TempoMap) -> f64 {
        let frame = self.current_frame();
        if let Some((clock, opening)) = self.laps() {
            return clock.beat(opening, frame);
        }
        let (tempo, anchors) = self.clock(project);
        SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo)
    }

    /// The tempo playing at the take's current input frame.
    pub(in crate::record) fn live_bpm(&self, project: &TempoMap) -> f64 {
        let frame = self.current_frame();
        if let Some((clock, opening)) = self.laps() {
            return clock.bpm(opening, frame);
        }
        let (tempo, anchors) = self.clock(project);
        let index = anchors.partition_point(|anchor| anchor.frame <= frame);
        match index.checked_sub(1) {
            Some(index) => anchors[index].bpm_at(frame, self.rate),
            None => tempo.clock_bpm(self.live_beat(project)),
        }
    }

    /// Continue the take on the project's edited tempo. `before` is the map that led until now.
    pub(in crate::record) fn follow_tempo(
        &mut self,
        project: &ProjectSession,
        before: TempoMap,
        lane: Option<TempoLane>,
        loss: Option<u64>,
    ) {
        self.follow_edit(project);
        let stamp = stamp(project);
        let bpm = match &lane {
            Some(lane) => lane.map.clock_bpm(0.0),
            None => project.document().manifest()["transport"]["bpm"]
                .as_f64()
                .unwrap_or(120.0),
        };
        self.tempo.count_in_edits += usize::from(self.count_in_waiting);
        self.tempo.edits.push(Edit {
            stamp,
            previous: (!before.has_tempo_lane()).then(|| before.bpm_at(0.0)),
            bpm,
            held: project.tempo_overridden(),
            lane: lane.clone(),
        });
        self.tempo.opening.get_or_insert(before);
        if self.tempo.laps.is_none()
            && let Some(clock) = LoopClock::over_project_loop(self.span, self.rate)
        {
            let transport = &project.document().manifest()["transport"];
            let beat = |key: &str, missing| transport[key].as_f64().unwrap_or(missing);
            let beats = [beat("loopStart", 0.0), beat("loopEnd", 4.0)];
            self.tempo.laps = Some(Laps { clock, beats });
        }
        if self.tempo.slot.is_none()
            && let Some(end) = self.span.punch_out.take()
        {
            // `move_punch_out` ends the take on the same beat of the new tempo.
            self.recorder.open_end();
            let beat = self.beat_at(end);
            let punch = (self.tempo.punch).get_or_insert(PunchOut { beat, end: None });
            punch.end = Some(end);
        }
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
            let mut bpm = bpm;
            let keeps_beat = project.tempo_overridden()
                || lane
                    .as_ref()
                    .is_some_and(|lane| matches!(lane.before, LaneLead::Held(_)));
            if let Some(lane) = &lane {
                if !keeps_beat {
                    beat = match &self.tempo.laps {
                        Some(laps) => {
                            let position = laps.clock.position(frame);
                            LoopRegion::keep_time(&lane.map, laps.beats, self.rate, position).0
                        }
                        None => lane.map.beat_at_sample(self.sample_at(frame), self.rate),
                    };
                }
                bpm = lane.map.clock_bpm(beat);
            } else if !keeps_beat {
                beat = match (&self.tempo.laps, TempoMap::constant(bpm)) {
                    (Some(laps), Ok(tempo)) => {
                        let position = laps.clock.position(frame);
                        LoopRegion::keep_time(&tempo, laps.beats, self.rate, position).0
                    }
                    _ => beat * bpm / self.bpm_at(frame),
                };
            }
            self.reach_tempo(stamp, frame, beat, bpm, None);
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

    /// The frames that were left of the count-in, at its first tempo, when the graph that the
    /// callback reports next changed its speed. A take that runs has none.
    pub(super) fn count_in_change(&mut self) -> Option<u64> {
        let clock = self.count_in.as_ref()?.count_in();
        let change = clock.change(self.tempo.count_in_changes)?;
        self.tempo.count_in_changes += 1;
        Some(change.left.round() as u64)
    }

    /// The beat of the take's first frame when recording was requested.
    pub(super) fn cue(&self, begin: u64, project: &TempoMap) -> f64 {
        match &self.tempo.lead_in {
            Some(lead_in) => lead_in.cue(),
            None => self.beat_at_sample(begin.into(), project),
        }
    }

    /// The beat of a take sample, which precedes the take during its count-in.
    pub(super) fn beat_at_sample(&self, sample: i128, project: &TempoMap) -> f64 {
        if self.tempo.opening.is_none() {
            return project.beat_at_sample(sample as f64, self.rate);
        }
        let left = i128::from(self.span.start) - sample;
        if let Some(lead_in) = self.tempo.lead_in.as_ref().filter(|_| left > 0) {
            return lead_in.beat_at(left as f64);
        }
        if let (Some((clock, opening)), Ok(frame)) = (self.laps(), u64::try_from(sample)) {
            return clock.unrolled_beat(opening, frame);
        }
        let (tempo, anchors) = self.clock(project);
        match u64::try_from(sample) {
            Ok(frame) if anchors.first().is_some_and(|first| first.frame <= frame) => {
                SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo)
            }
            _ => tempo.beat_at_sample(sample as f64, self.rate),
        }
    }

    /// The transport's laps since the first tempo edit of a take over the song loop, and the map
    /// before it.
    pub(super) fn laps(&self) -> Option<(&LoopClock, &TempoMap)> {
        Some((
            &self.tempo.laps.as_ref()?.clock,
            self.tempo.opening.as_ref()?,
        ))
    }

    fn bpm_at(&self, frame: u64) -> f64 {
        let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
        if let Some((clock, opening)) = self.laps() {
            return clock.bpm(opening, frame);
        }
        let (tempo, anchors) = self.clock(opening);
        let index = anchors.partition_point(|anchor| anchor.frame <= frame);
        match index.checked_sub(1) {
            Some(index) => anchors[index].bpm_at(frame, self.rate),
            None => tempo.clock_bpm(self.beat_at(frame)),
        }
    }

    fn sample_at(&self, frame: u64) -> f64 {
        let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
        let (tempo, anchors) = self.clock(opening);
        let index = anchors.partition_point(|anchor| anchor.frame <= frame);
        match index.checked_sub(1) {
            Some(index) => anchors[index].sample_at(frame, self.rate),
            None => tempo.sample_at(self.beat_at(frame), self.rate),
        }
    }

    /// Where the playhead went back, at a slower tempo or a wrap of an edited loop. Each has its
    /// take frame, the beat it left, and the beat it landed on.
    pub(in crate::record) fn returns(&self, after: u64, until: u64) -> Vec<(u64, f64, f64)> {
        if let Some((clock, opening)) = self.laps() {
            return clock.jumps(opening, after.saturating_add(1)..until.saturating_add(1));
        }
        let anchors = match &self.session {
            Some(session) if self.tempo.played.is_some() => &session.clock[..],
            _ => &[],
        };
        SessionTempoAnchor::returns(anchors, after.saturating_add(1)..=until, self.rate).collect()
    }

    fn beat_at(&self, frame: u64) -> f64 {
        let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
        if let Some((clock, opening)) = self.laps() {
            return clock.beat(opening, frame);
        }
        let (tempo, anchors) = self.clock(opening);
        SessionTempoAnchor::beat_at_frame(anchors, frame, self.rate, tempo)
    }

    /// The callback changed graphs at `frame` of the take. Unplayed older edits fold into `next`.
    /// `count_in` is what was left of the count-in, if it was running.
    pub(super) fn reach_tempo(
        &mut self,
        next: GraphStamp,
        frame: u64,
        beat: f64,
        bpm: f64,
        count_in: Option<u64>,
    ) {
        self.tempo.played = Some(bpm);
        if let Some(end) = self.punch_out().filter(|&end| end <= frame) {
            // The take was over before the new tempo played.
            self.stop_at(end);
        }
        if self.stop.is_some_and(|(stop, _)| frame >= stop) {
            return;
        }
        let count = self
            .tempo
            .edits
            .partition_point(|edit| edit.stamp.revision <= next.revision);
        let edits = self.tempo.edits.drain(..count).collect::<Vec<_>>();
        let lane = edits
            .last()
            .and_then(|edit| edit.lane.as_ref())
            .map(|lane| Arc::clone(&lane.map));
        self.write_tempo(&edits, (frame, count_in), beat, bpm, true);
        self.move_punch_out(frame, beat, bpm, lane.as_deref());
    }

    /// The punch-out frame while the callback has yet to reach an edit.
    pub(super) fn punch_out(&self) -> Option<u64> {
        self.tempo.punch.as_ref()?.end
    }

    /// Keep the punch-out on its beat, `beat` being the one that plays at `frame` of the take.
    fn move_punch_out(&mut self, frame: u64, beat: f64, bpm: f64, lane: Option<&TempoMap>) {
        let awaits = self.awaits_tempo();
        let Some(punch) = &mut self.tempo.punch else {
            return;
        };
        let left = match lane {
            Some(map) if punch.beat > beat => {
                (map.sample_at(punch.beat, self.rate) - map.sample_at(beat, self.rate)).max(0.0)
            }
            Some(_) => 0.0,
            None => (punch.beat - beat).max(0.0) * 60.0 * f64::from(self.rate) / bpm,
        };
        let end = Some(frame.saturating_add(left.round() as u64));
        // A later edit that has not played yet still moves the end.
        (punch.end, self.span.punch_out) = if awaits { (end, None) } else { (None, end) };
    }

    /// The project already carries tempos that the take ended before playing.
    pub(super) fn finish_tempo(&mut self, end: u64) {
        let edits = std::mem::take(&mut self.tempo.edits);
        if let Some(last) = edits.last() {
            let beat = match &self.tempo.slot {
                Some(slot) => slot.beat(end),
                None => self.beat_at(end),
            };
            let bpm = match &last.lane {
                Some(lane) => lane.map.clock_bpm(beat),
                None => last.bpm,
            };
            self.write_tempo(&edits, (end, None), beat, bpm, false);
        }
    }

    fn write_tempo(
        &mut self,
        edits: &[Edit],
        (frame, count_in): (u64, Option<u64>),
        beat: f64,
        bpm: f64,
        played: bool,
    ) {
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return;
        };
        let lane = last.lane.as_ref().map(|last| {
            let before = edits
                .iter()
                .find_map(|edit| edit.lane.as_ref())
                .expect("last edit carries a lane")
                .before
                .clone();
            TempoLane {
                map: Arc::clone(&last.map),
                before,
            }
        });
        let keeps_beat = last.held
            || lane
                .as_ref()
                .is_some_and(|lane| matches!(lane.before, LaneLead::Held(_)));
        let clock = match &lane {
            Some(lane) => Ok(Arc::clone(&lane.map)),
            None => TempoMap::constant(bpm).map(Arc::new),
        };
        let region = match (&self.tempo.laps, clock) {
            (Some(laps), Ok(tempo)) if count_in.is_some() => {
                Some(LoopRegion::waiting(&tempo, laps.beats, self.rate, beat))
            }
            (Some(laps), Ok(tempo)) => {
                // Where the playhead would be without a wrap at the loop end of the new tempo.
                let kept = if played && !keeps_beat {
                    tempo.frame_to_beat(laps.clock.position(frame), self.rate)
                } else {
                    self.beat_at(frame)
                };
                Some(LoopRegion::at_beat(
                    &tempo, laps.beats, self.rate, beat, kept,
                ))
            }
            _ => None,
        };
        let change = ProjectTempo {
            frame,
            beat,
            bpm,
            previous: first.previous,
            held: last.held,
            region,
            count_in,
            lane,
        };
        if self.tempo.slot.is_some() {
            self.write_slot_tempo(change);
            return;
        }
        let exclusive = self.performance_only();
        let Some(session) = &mut self.session else {
            return;
        };
        if !session
            .sink
            .project_tempo(session.stamp.generation, change.clone())
        {
            session.invalidate();
            if exclusive {
                self.report.problem = Some("The new tempo could not be recorded.".into());
            }
            return;
        }
        if count_in.is_some() {
            let opening = self.tempo.opening.as_ref().expect("an edited take tempo");
            (self.tempo.lead_in)
                .get_or_insert_with(|| LeadIn::new(opening, frame, self.rate))
                .edit(&change);
        }
        if let Some(laps) = &mut self.tempo.laps {
            if laps.clock.edit(&change).is_err() || self.recorder.follow_loop(&change).is_err() {
                self.report
                    .problem
                    .get_or_insert_with(|| "The new tempo could not be recorded.".into());
            }
            return;
        }
        if count_in.is_some() || (first.previous.is_none() && !self.tempo.anchored) {
            // The lane still maps every frame before its first edit. The take has no frame
            // before the end of its count-in.
            session.clock.clear();
        }
        self.tempo.anchored |= count_in.is_none();
        session.clock.push(change.anchor());
    }
}
