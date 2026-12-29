// SPDX-License-Identifier: AGPL-3.0-only
// Tempo write behavior adapted from Nota's EngineAutomationWrite.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Context;
use ndms_session::{
    AutomationBreakpoint as Point, AutomationLaneKey, Command, MAX_BUILTIN_AUTOMATION_POINTS,
    ProjectSession, SessionError, Stamp,
};
use ndms_transport::TempoMap;
use serde_json::Value;

use super::automation_loop::LoopWrites;
use crate::{
    Desktop,
    playback::{GraphChange, GraphReadiness},
    song::array,
};

#[derive(Clone, Copy)]
pub(crate) enum Gesture {
    Drag { bpm: f64, changed: bool },
    Release { bpm: f64, changed: bool },
    Set(f64),
}

#[derive(Default)]
pub(crate) struct TempoRecording {
    pub(crate) armed: bool,
    pub(crate) transport_armed: bool,
    independent_paused: bool,
    drag: DragPass,
}

#[derive(Default)]
enum DragPass {
    #[default]
    Idle,
    /// Not recorded: the tempo is only heard until its release sets it.
    Moving(f64),
    Writing(Pass),
    Cancelled,
}

struct Pass {
    stamp: Stamp,
    source: TempoSource,
    values: Vec<Point>,
    playback_loop: Option<Box<LoopWrites<Vec<Point>>>>,
    last_beat: f64,
}

struct TempoSource {
    lane: Option<Value>,
    bpm: Value,
    manual_bpm: Option<f64>,
}

fn tempo_lane(manifest: &Value) -> Option<&Value> {
    array(&manifest["master"]["automation"])
        .iter()
        .find(|lane| AutomationLaneKey::from_lane(lane) == Some(AutomationLaneKey(6, -1, -1)))
}

impl TempoSource {
    fn new(session: &ProjectSession) -> Self {
        let manifest = session.document().manifest();
        Self {
            lane: tempo_lane(manifest).cloned(),
            bpm: manifest["transport"]["bpm"].clone(),
            manual_bpm: session.manual_tempo_bpm(),
        }
    }

    fn matches(&self, session: &ProjectSession) -> bool {
        let manifest = session.document().manifest();
        self.lane.as_ref() == tempo_lane(manifest)
            && self.bpm == manifest["transport"]["bpm"]
            && self.manual_bpm == session.manual_tempo_bpm()
    }
}

impl Pass {
    fn advance_loop(&mut self, beat: f64) {
        if let Some(laps) = &mut self.playback_loop
            && let Some(start) = laps.advance(beat, &mut self.values, std::convert::identity)
        {
            self.last_beat = start;
        }
    }

    fn sample(&mut self, beat: f64, bpm: f64) -> Result<(), SessionError> {
        if !(0.0..=1e8).contains(&beat) || !(20.0..=300.0).contains(&bpm) {
            return Err(SessionError::InvalidEdit(
                "invalid tempo write position or BPM",
            ));
        }
        self.advance_loop(beat);
        if beat < self.last_beat {
            return Err(SessionError::InvalidEdit(
                "the tempo write crossed a seek or loop",
            ));
        }
        let held_at = std::mem::replace(&mut self.last_beat, beat);
        if let Some(last) = self.values.last_mut() {
            if beat == last.beat {
                last.value = bpm;
                return Ok(());
            }
            if last.value == bpm {
                return Ok(());
            }
            if held_at > last.beat && held_at < beat {
                let value = last.value;
                self.values.push(Point {
                    beat: held_at,
                    value,
                    curve: 0.0,
                });
            }
        }
        if self.values.len() >= MAX_BUILTIN_AUTOMATION_POINTS {
            return Err(SessionError::InvalidEdit("automation point limit reached"));
        }
        self.values.push(Point {
            beat,
            value: bpm,
            curve: 0.0,
        });
        Ok(())
    }

    fn commit(
        mut self,
        session: &mut ProjectSession,
        end: f64,
        bpm: f64,
    ) -> Result<Stamp, SessionError> {
        if self.stamp != session.stamp() {
            return Err(SessionError::Stale {
                expected: self.stamp,
                current: session.stamp(),
            });
        }
        self.sample(end, bpm)?;
        let manifest = session.document().manifest();
        let mut original = TempoMap::from_manifest(manifest)?;
        let lane = tempo_lane(manifest);
        let mut old = lane
            .map_or(&[][..], |lane| array(&lane["points"]))
            .iter()
            .map(|point| Point {
                beat: point["beat"].as_f64().unwrap_or_default(),
                value: point["value"].as_f64().unwrap_or_default(),
                curve: point["curve"].as_f64().unwrap_or_default(),
            })
            .collect::<Vec<_>>();
        old.sort_by(|a, b| a.beat.total_cmp(&b.beat));

        if let Some(laps) = &self.playback_loop {
            for values in laps.completed() {
                (old, original) =
                    Self::splice(&old, &original, values, values.last().unwrap().beat)?;
            }
        }
        let (points, _) = Self::splice(&old, &original, &self.values, end)?;
        session.apply_recorded_tempo(self.stamp, points)
    }

    fn splice(
        old: &[Point],
        original: &TempoMap,
        values: &[Point],
        end: f64,
    ) -> Result<(Vec<Point>, TempoMap), SessionError> {
        let start = values[0].beat;
        let prefix = old.partition_point(|p| p.beat < start);
        let suffix = old.partition_point(|p| p.beat <= end);
        let mut points = old[..prefix].to_vec();
        if start > 0.0 {
            if let Some(left) = points.last_mut() {
                if let Some(right) = old.get(prefix) {
                    left.curve *= (start - left.beat) / (right.beat - left.beat);
                }
            } else {
                points.push(Point {
                    beat: 0.0,
                    value: original.bpm_at(0.0),
                    curve: 0.0,
                });
            }
            points.push(Point {
                beat: start,
                value: original.bpm_before(start),
                curve: 0.0,
            });
        }
        points.extend_from_slice(values);
        // Keep the held interval visible even on a new lane with no later point.
        let last = *values.last().unwrap();
        if last.beat < end {
            points.push(Point { beat: end, ..last });
        }
        if let Some(right) = old.get(suffix) {
            if let Some(left) = suffix.checked_sub(1).and_then(|index| old.get(index)) {
                points.last_mut().unwrap().curve =
                    left.curve * (right.beat - end) / (right.beat - left.beat);
            }
            points.extend_from_slice(&old[suffix..]);
        }

        let compiled = TempoMap::from_points(
            &points
                .iter()
                .map(|point| ndms_transport::TempoPoint {
                    beat: point.beat,
                    bpm: point.value,
                    curve: point.curve,
                })
                .collect::<Vec<_>>(),
        )?;
        if !values
            .iter()
            .all(|point| compiled.change_beats().any(|beat| beat == point.beat))
        {
            return Err(SessionError::InvalidEdit(
                "tempo write points are too close together",
            ));
        }
        Ok((points, compiled))
    }
}

impl TempoRecording {
    pub(crate) fn write_armed(&self) -> bool {
        self.transport_armed || (self.armed && !self.independent_paused)
    }

    pub(crate) fn independent_paused(&self) -> bool {
        self.independent_paused
    }

    pub(crate) fn toggle_independent(&mut self) {
        self.armed = !self.armed;
        self.independent_paused = false;
    }

    pub(super) fn resume_independent(&mut self) {
        self.independent_paused = false;
    }

    pub(crate) fn stop_transport(&mut self) {
        // An explicitly enabled standalone pass can span playback restarts.
        if self.transport_armed {
            self.end_recording();
        }
    }

    pub(super) fn end_recording(&mut self) {
        self.transport_armed = false;
        // Keep the user's AUTO REC selection without restarting writes on the next Play.
        self.independent_paused = self.armed;
        self.cancel();
    }

    pub(crate) fn transport_drag_pending(&self) -> bool {
        self.transport_armed && matches!(self.drag, DragPass::Writing(_))
    }

    pub(crate) fn finish_transport_drag(
        &mut self,
        session: &mut ProjectSession,
        beat: f64,
    ) -> Result<bool, SessionError> {
        if !self.transport_drag_pending() {
            return Ok(false);
        }
        let DragPass::Writing(mut pass) = std::mem::replace(&mut self.drag, DragPass::Cancelled)
        else {
            unreachable!();
        };
        let stamp = session.stamp();
        if stamp.generation != pass.stamp.generation || !pass.source.matches(session) {
            return Err(SessionError::Stale {
                expected: pass.stamp,
                current: stamp,
            });
        }
        pass.stamp = stamp;
        pass.advance_loop(beat);
        let last_beat = pass.last_beat;
        let bpm = pass.values.last().unwrap().value;
        let after = pass.commit(session, beat.max(last_beat), bpm)?;
        Ok(after != stamp)
    }

    pub(crate) fn in_progress(&self) -> bool {
        !matches!(self.drag, DragPass::Idle)
    }

    /// The tempo of the drag so far, and whether it is being written into the Tempo lane.
    pub(crate) fn heard(&self) -> Option<(f64, bool)> {
        match &self.drag {
            DragPass::Moving(bpm) => Some((*bpm, false)),
            DragPass::Writing(pass) => Some((pass.values.last()?.value, true)),
            DragPass::Idle | DragPass::Cancelled => None,
        }
    }

    pub(crate) fn cancel(&mut self) {
        match self.drag {
            // The release of an unrecorded drag still sets its tempo.
            DragPass::Moving(_) => self.drag = DragPass::Idle,
            DragPass::Writing(_) => self.drag = DragPass::Cancelled,
            DragPass::Idle | DragPass::Cancelled => {}
        }
    }
}

/// A tempo tapped while a take still depends on the project revision it started from.
pub(super) struct TappedTempo {
    generation: u64,
    bpm: f64,
}

impl super::RecordingState {
    fn holds_tempo(&self) -> bool {
        self.busy() || self.retry.is_some() || !self.slot_landings.is_empty()
    }

    /// Whether a running take still has to learn from the callback where a new tempo starts.
    pub(super) fn awaits_tempo(&self) -> bool {
        let primary = match &self.phase {
            super::Phase::Capturing(capture) => Some(capture.as_ref()),
            _ => None,
        };
        (primary.into_iter())
            .chain(
                self.joined_slots
                    .iter()
                    .filter_map(super::slot::Joined::capture),
            )
            .any(|capture| capture.awaits_tempo() && capture.follows_graph())
    }
}

impl Desktop {
    /// Whether the running take continues through a tempo change. Every other recording keeps
    /// the revision it started from until it has landed.
    pub(crate) fn take_follows_tempo(&self) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let takes = if self.recording.slot_take_in_progress() {
            self.recording.slots_take_tempo(&workspace.session)
        } else {
            matches!(&self.recording.phase, super::Phase::Capturing(capture)
                if capture.takes_tempo(&workspace.session))
        };
        takes
            && self.recording.joining_slot.is_none()
            && self.recording.slot_landings.is_empty()
            && self.recording.retry.is_none()
            && !self.tempo_recording.write_armed()
            && self.pending_project_save.is_none()
            && !self.strata_busy()
    }

    /// The take fails with its data kept if the edited graph cannot play.
    pub(super) fn poll_take_tempo(&mut self) {
        if self.recording.awaits_tempo()
            && let Some(workspace) = &self.workspace
            && self.playback.graph_readiness(&workspace.session) == GraphReadiness::Failed
        {
            for capture in self.recording.captures_mut() {
                if capture.awaits_tempo() && !capture.stopping() {
                    capture.tempo_failed();
                }
            }
        }
    }

    pub(crate) fn set_tapped_tempo(&mut self, bpm: f64, ctx: &Context) {
        let Some(stamp) = self.workspace.as_ref().map(|w| w.session.stamp()) else {
            return;
        };
        let language = self.settings.preview().ui_language();
        let label = language.text("Tap tempo");
        if self.take_follows_tempo() {
            self.recording.tapped_tempo = None;
            if self.apply_manual_tempo(stamp, bpm, ctx) {
                self.status(format!("{label} · {bpm:.0} BPM"));
            }
            return;
        }
        if self.recording.holds_tempo() {
            self.recording.tapped_tempo = Some(TappedTempo {
                generation: stamp.generation,
                bpm,
            });
            let starting = self.recording.active_slot.is_none()
                && matches!(&self.recording.phase, super::Phase::Capturing(capture)
                    if capture.tempo_waits_for_start());
            let when = language.text(if starting {
                "Applies when recording starts"
            } else {
                "Applies after recording"
            });
            self.status(format!("{label} · {bpm:.0} BPM · {when}"));
            return;
        }
        self.recording.tapped_tempo = None;
        if self.tempo_gesture(stamp, Some(Gesture::Set(bpm)), ctx) {
            self.status(format!("{label} · {bpm:.0} BPM"));
        }
    }

    pub(super) fn commit_tapped_tempo(&mut self, ctx: &Context) {
        if self.recording.holds_tempo() && !self.take_follows_tempo()
            || self.strata_busy()
            || self.pending_project_save.is_some()
        {
            return;
        }
        let Some(TappedTempo { generation, bpm }) = self.recording.tapped_tempo.take() else {
            return;
        };
        let Some(stamp) = self
            .workspace
            .as_ref()
            .map(|w| w.session.stamp())
            .filter(|stamp| stamp.generation == generation)
        else {
            return;
        };
        self.apply_manual_tempo(stamp, bpm, ctx);
    }

    /// The playhead keeps its time, or its beat while a manual tempo leads over the Tempo lane.
    /// Launched Session slots keep playing.
    fn apply_manual_tempo(&mut self, stamp: Stamp, bpm: f64, ctx: &Context) -> bool {
        if self.strata_busy() {
            return false;
        }
        let follows = self.take_follows_tempo();
        let Some(workspace) = &mut self.workspace else {
            return false;
        };
        let before = workspace.session.playback_tempo();
        match workspace
            .session
            .apply_manual(stamp, &[Command::SetTempo { bpm }])
        {
            Ok(after) => {
                if after != stamp {
                    let mut change = GraphChange::ListenerTempo;
                    if follows && let Ok(before) = before {
                        let loss = self.playback.recording_session_loss();
                        if self.recording.slot_take_in_progress() {
                            (self.recording).slots_follow_tempo(&workspace.session, &before, loss);
                            change = GraphChange::TakeTempo;
                        } else if let super::Phase::Capturing(capture) = &mut self.recording.phase {
                            capture.follow_tempo(&workspace.session, before, loss);
                            if capture.follows_graph() {
                                change = GraphChange::TakeTempo;
                            }
                        }
                    }
                    self.revision_changed_for_graph(ctx, change);
                }
                true
            }
            Err(error) => {
                self.error("Could not edit project", error);
                false
            }
        }
    }

    pub(crate) fn tempo_gesture(
        &mut self,
        stamp: Stamp,
        gesture: Option<Gesture>,
        ctx: &Context,
    ) -> bool {
        let held = self.recording.busy() && !self.take_follows_tempo();
        if held || self.modal.is_some() || self.settings.is_open() {
            self.tempo_recording.cancel();
            return false;
        }
        let Some(gesture) = gesture else {
            let still_held = ctx.input(|input| {
                input.focused
                    && input.pointer.primary_down()
                    && !input.key_pressed(eframe::egui::Key::Escape)
            });
            // A new project revision gives the tempo field a new widget ID.
            if !self.tempo_recording.transport_drag_pending() || !still_held {
                self.tempo_recording.drag = DragPass::Idle;
            }
            return false;
        };
        let Some(workspace) = &mut self.workspace else {
            return false;
        };
        if stamp != workspace.session.stamp() {
            self.tempo_recording.cancel();
            return false;
        }

        let drag = std::mem::take(&mut self.tempo_recording.drag);
        if matches!(drag, DragPass::Cancelled) {
            if matches!(gesture, Gesture::Drag { .. }) {
                self.tempo_recording.drag = DragPass::Cancelled;
            }
            return false;
        }
        let active = self.tempo_recording.write_armed() && self.playback.playing;
        if !active {
            let bpm = match (drag, gesture) {
                (DragPass::Writing(_), Gesture::Drag { .. }) => {
                    self.tempo_recording.drag = DragPass::Cancelled;
                    return false;
                }
                (DragPass::Writing(_), _) => return false,
                (_, Gesture::Drag { bpm, changed }) => {
                    if changed {
                        self.tempo_recording.drag = DragPass::Moving(bpm);
                        ctx.request_repaint();
                    }
                    return false;
                }
                (_, Gesture::Set(bpm) | Gesture::Release { bpm, changed: true }) => bpm,
                (_, Gesture::Release { changed: false, .. }) => return false,
            };
            return self.apply_manual_tempo(stamp, bpm, ctx);
        }

        let beat = self.playback.beat;
        let pass = match drag {
            DragPass::Writing(pass) if !matches!(gesture, Gesture::Set(_)) => Some(pass),
            _ => None,
        };
        let (bpm, finished, changed) = match gesture {
            Gesture::Drag { bpm, changed } => (bpm, false, changed),
            Gesture::Release { bpm, changed } => (bpm, true, changed),
            Gesture::Set(bpm) => (bpm, true, true),
        };
        if pass.is_none() && (!changed || bpm == workspace.song.tempo.bpm_at(beat)) {
            return false;
        }
        if self.freeze.is_some()
            || self.script_scene_capture.is_some()
            || !self.playback.tempo_write_available(&workspace.session)
        {
            let message = self
                .settings
                .preview()
                .ui_language()
                .text("Tempo automation recording needs playback without count-in.");
            self.status(message);
            if !finished {
                self.tempo_recording.drag = DragPass::Cancelled;
            }
            return false;
        }
        let mut pass = pass.unwrap_or_else(|| Pass {
            stamp,
            source: TempoSource::new(&workspace.session),
            values: Vec::new(),
            playback_loop: LoopWrites::new(&workspace.session, beat),
            last_beat: beat,
        });
        if pass.stamp != stamp {
            return false;
        }
        if !finished {
            match pass.sample(beat, bpm) {
                Ok(()) => {
                    self.tempo_recording.drag = DragPass::Writing(pass);
                    ctx.request_repaint();
                }
                Err(error) => {
                    self.tempo_recording.drag = DragPass::Cancelled;
                    self.error("Could not record tempo", error);
                }
            }
            return false;
        }
        match pass.commit(&mut workspace.session, beat, bpm) {
            Ok(after) => {
                if after != stamp {
                    self.playback.release_recorded_tempo();
                    self.revision_changed_for_graph(ctx, GraphChange::ListenerTempo);
                }
                true
            }
            Err(error) => {
                self.error("Could not record tempo", error);
                false
            }
        }
    }
}
