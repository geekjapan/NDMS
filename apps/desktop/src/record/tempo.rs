// SPDX-License-Identifier: AGPL-3.0-only
// Tempo write behavior adapted from Nota's EngineAutomationWrite.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use eframe::egui::Context;
use ndms_recording::{LaneLead, TempoLane};
use ndms_session::{
    AutomationBreakpoint as Point, AutomationLaneKey, Command, MAX_BUILTIN_AUTOMATION_POINTS,
    ProjectSession, SessionError, Stamp,
};
use ndms_transport::TempoMap;
use serde_json::Value;

use super::automation_loop::LoopWrites;
use crate::{
    Action, Desktop,
    playback::{GraphChange, GraphReadiness},
    song::array,
    workspace_ui::transport_readouts::Clock,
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
    field_epoch: u64,
    queued_tap_revision: Option<(Stamp, Stamp)>,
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
    fn new(session: &ProjectSession, beat: f64) -> Self {
        Self {
            stamp: session.stamp(),
            source: TempoSource::new(session),
            values: Vec::new(),
            playback_loop: LoopWrites::new(session, beat),
            last_beat: beat,
        }
    }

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
        self,
        session: &mut ProjectSession,
        end: f64,
        bpm: f64,
    ) -> Result<Stamp, SessionError> {
        self.commit_from(session, end, bpm, None)
    }

    fn commit_from(
        mut self,
        session: &mut ProjectSession,
        end: f64,
        bpm: f64,
        base: Option<f64>,
    ) -> Result<Stamp, SessionError> {
        if self.stamp != session.stamp() {
            return Err(SessionError::Stale {
                expected: self.stamp,
                current: session.stamp(),
            });
        }
        self.sample(end, bpm)?;
        let manifest = session.document().manifest();
        let lane = tempo_lane(manifest);
        let mut original = match (lane, base) {
            (None, Some(bpm)) => TempoMap::constant(bpm.clamp(20.0, 300.0))?,
            (None, None) => {
                let bpm = manifest["transport"]["bpm"]
                    .as_f64()
                    .unwrap_or(120.0)
                    .clamp(20.0, 300.0);
                TempoMap::constant(bpm)?
            }
            (Some(_), _) => TempoMap::from_manifest(manifest)?,
        };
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

    /// Write one tempo at the playhead, or add it to the move in progress.
    pub(crate) fn write_at(
        &mut self,
        session: &mut ProjectSession,
        beat: f64,
        bpm: f64,
    ) -> Result<Stamp, SessionError> {
        if let DragPass::Writing(pass) = &mut self.drag {
            pass.sample(beat, bpm)?;
            return Ok(session.stamp());
        }
        Pass::new(session, beat).commit(session, beat, bpm)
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

    pub(crate) fn field_epoch(&self) -> u64 {
        self.field_epoch
    }

    pub(crate) fn field_revision_matches(&self, before: Stamp, current: Stamp) -> bool {
        before == current || self.queued_tap_revision == Some((before, current))
    }

    pub(crate) fn cancel(&mut self) {
        self.field_epoch = self.field_epoch.wrapping_add(1);
        self.queued_tap_revision = None;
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
    arrangement_start: bool,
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
        !self.arrangement_tempo_start_completing() && self.take_carries_tempo()
    }

    /// Carry edits admitted during the count-in across a concurrent callback start.
    pub(crate) fn take_carries_tempo(&self) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let takes = if self.recording.slot_take_in_progress() {
            self.recording.slots_take_tempo(&workspace.session)
        } else {
            matches!(&self.recording.phase, super::Phase::Capturing(capture)
                if capture.takes_tempo(&workspace.session))
                && self.take_allows_edits()
        };
        takes
            && self.recording.joining_slot.is_none()
            && self.recording.slot_landings.is_empty()
            && self.recording.retry.is_none()
            && self.pending_project_save.is_none()
    }

    /// The tempo currently playing or shown in the transport readout.
    fn playing_tempo_bpm(&self) -> Option<f64> {
        let workspace = self.workspace.as_ref()?;
        if let super::Phase::Capturing(capture) = &self.recording.phase
            && !capture.follows_graph()
        {
            return Some(capture.live_bpm(&workspace.song.tempo));
        }
        Some(Clock::read(workspace, &self.playback).bpm)
    }

    /// Step the shown tempo as Nota's `transport.tempoDown` / `transport.tempoUp` do:
    /// `MainWindow.Commands.cs:137-138` and `TransportViewModel.cs:379-396`.
    pub(crate) fn stepped_tempo_bpm(&self, direction: i8) -> Option<f64> {
        let bpm = self.playing_tempo_bpm()?;
        let shown = (bpm * 100.0).round_ties_even() / 100.0;
        Some((shown.round_ties_even() + f64::from(direction)).clamp(20.0, 999.0))
    }

    fn running_arrangement_take(&self) -> bool {
        !self.recording.slot_take_in_progress()
            && matches!(
                &self.recording.phase,
                super::Phase::Capturing(capture) if capture.writes_tempo_lane()
            )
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

    fn arrangement_tempo_start_waiting(&self) -> bool {
        !self.recording.slot_take_in_progress()
            && matches!(&self.recording.phase, super::Phase::Capturing(capture)
            if capture.owns_count_in_transport() && capture.count_in_waiting() && !capture.stopping())
    }

    /// A tempo gesture can arrive after the callback starts the take and before the UI
    /// imports that boundary. Finish the same transition the recording tick uses.
    fn sync_arrangement_tempo_start(&mut self) -> bool {
        if !self.arrangement_tempo_start_waiting() || self.playback.slot_count_pending() {
            return false;
        }
        self.poll_session_capture();
        let super::Phase::Capturing(capture) = &mut self.recording.phase else {
            return false;
        };
        capture.poll_arrangement_count_in(&mut self.playback);
        !capture.count_in_waiting() && !capture.stopping()
    }

    /// A new input after the callback follows any tap queued before it.
    fn sync_arrangement_tempo_input(&mut self, ctx: &Context) -> Option<(Stamp, Stamp)> {
        if !self.sync_arrangement_tempo_start() {
            return None;
        }
        self.commit_tap_before_edit(ctx)
    }

    pub(crate) fn count_in_has_queued_tap(&self) -> bool {
        self.recording.tapped_tempo.is_some()
            && self.arrangement_tempo_start_waiting()
            && self.take_follows_tempo()
    }

    fn commit_tap_before_edit(&mut self, ctx: &Context) -> Option<(Stamp, Stamp)> {
        let before = self.workspace.as_ref()?.session.stamp();
        self.commit_tapped_tempo(ctx);
        let after = self.workspace.as_ref()?.session.stamp();
        (before != after).then_some((before, after))
    }

    /// Playback publishes its first playing block before reporting count-in completion.
    fn arrangement_tempo_start_completing(&self) -> bool {
        self.arrangement_tempo_start_waiting() && self.playback.arrangement_callback_playing()
    }

    pub(crate) fn arrangement_tap_waits_for_completed_start(&self) -> bool {
        self.recording.tapped_tempo.is_some() && self.arrangement_tempo_start_completing()
    }

    /// Consume a queued tap while a completed Arrangement take can still write a step.
    pub(super) fn commit_arrangement_stop_tempo(&mut self, ctx: &Context) {
        if self.recording.tapped_tempo.is_some()
            && !self.recording.slot_take_in_progress()
            && matches!(&self.recording.phase, super::Phase::Capturing(capture)
                if capture.owns_count_in_transport() && !capture.stopping())
            && (!self.arrangement_tempo_start_waiting() || self.sync_arrangement_tempo_start())
        {
            self.commit_tapped_tempo(ctx);
        }
    }

    /// Import the Arrangement start before checking whether a project tempo edit can proceed.
    pub(crate) fn sync_take_tempo_edit(&mut self, action: &mut Action, ctx: &Context) {
        if !self.arrangement_tempo_start_waiting() {
            return;
        }
        let edits_tempo = match &*action {
            Action::Commands(commands)
            | Action::PanelCommands(_, commands)
            | Action::ControllerCommands(commands) => commands
                .iter()
                .any(|command| matches!(command, Command::SetTempo { .. })),
            Action::Undo | Action::Redo => {
                self.recording.tapped_tempo.is_some()
                    || self.workspace.as_ref().is_some_and(|workspace| {
                        workspace
                            .session
                            .history_take_impact(matches!(action, Action::Redo))
                            .is_ok_and(|impact| impact.is_some_and(|impact| impact.tempo))
                    })
            }
            _ => false,
        };
        let follows_tap =
            self.recording.tapped_tempo.is_some() && self.edit_follows_queued_tap(action);
        let mut transition = if edits_tempo || follows_tap {
            self.sync_arrangement_tempo_input(ctx)
        } else {
            None
        };
        if transition.is_none() && follows_tap && self.count_in_has_queued_tap() {
            transition = self.commit_tap_before_edit(ctx);
        }
        if let Some((before, after)) = transition
            && let Action::PanelCommands(stamp, _) = action
            && *stamp == before
        {
            *stamp = after;
        }
    }

    /// The ordinary recording tick commits the tap before subsequent edits and history steps.
    /// Validate command inputs before doing the same on an input that arrives between ticks.
    fn edit_follows_queued_tap(&self, action: &Action) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let session = &workspace.session;
        let (stamp, commands) = match action {
            Action::Undo | Action::Redo => return true,
            Action::Commands(commands) | Action::ControllerCommands(commands) => {
                (session.stamp(), commands)
            }
            Action::PanelCommands(stamp, commands) => (*stamp, commands),
            _ => return false,
        };
        !commands.is_empty()
            && session.preview(stamp, commands).is_ok()
            && self.take_follows(action)
    }

    pub(crate) fn set_tapped_tempo(&mut self, bpm: f64, ctx: &Context) {
        self.sync_arrangement_tempo_input(ctx);
        let completing = self.arrangement_tempo_start_completing();
        let Some(stamp) = self.workspace.as_ref().map(|w| w.session.stamp()) else {
            return;
        };
        let language = self.settings.preview().ui_language();
        let label = language.text("Tap tempo");
        if !completing && self.take_carries_tempo() {
            if !self.arrangement_tempo_start_waiting() {
                self.recording.tapped_tempo = None;
            }
            if self.apply_manual_tempo(stamp, bpm, true, ctx) {
                self.status(format!("{label} · {bpm:.0} BPM"));
            }
            return;
        }
        if self.recording.holds_tempo() {
            self.recording.tapped_tempo = Some(TappedTempo {
                generation: stamp.generation,
                bpm,
                arrangement_start: self.arrangement_tempo_start_waiting(),
            });
            let starting = self.recording.active_slot.is_none()
                && matches!(&self.recording.phase, super::Phase::Capturing(capture)
                    if capture.tempo_waits_for_start());
            let when = language.text(if starting || completing {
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

    /// A tempo step from a controller changes a running take at once, as in the reference:
    /// MainWindow.Commands.cs 137-138.
    pub(crate) fn step_take_tempo(&mut self, action: &Action, ctx: &Context) -> bool {
        let Action::ControllerCommands(commands) = action else {
            return false;
        };
        let [Command::SetTempo { bpm }] = commands[..] else {
            return false;
        };
        self.sync_arrangement_tempo_input(ctx);
        if self.take_follows_tempo() {
            if let Some(stamp) = self.workspace.as_ref().map(|w| w.session.stamp()) {
                self.apply_manual_tempo(stamp, bpm, true, ctx);
            }
            return true;
        }
        let refused = self.recording.holds_tempo();
        if refused {
            let language = self.settings.current.ui_language();
            self.status(language.text(crate::FINISH_RECORDING));
        }
        refused
    }

    pub(super) fn commit_tapped_tempo(&mut self, ctx: &Context) {
        if self.recording.tapped_tempo.is_none() {
            return;
        }
        self.sync_arrangement_tempo_start();
        let follows = self.take_follows_tempo();
        if self.recording.holds_tempo() && !follows
            || self.strata_busy()
            || self.pending_project_save.is_some()
        {
            return;
        }
        let Some(TappedTempo {
            generation,
            bpm,
            arrangement_start,
        }) = self.recording.tapped_tempo.take()
        else {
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
        if self.apply_manual_tempo(stamp, bpm, follows, ctx)
            && arrangement_start
            && follows
            && let Some(after) = self.workspace.as_ref().map(|w| w.session.stamp())
            && after != stamp
        {
            self.tempo_recording.queued_tap_revision = Some((stamp, after));
        }
    }

    /// The playhead keeps its time, or its beat while a manual tempo leads over the Tempo lane.
    /// Launched Session slots keep playing. During a running Arrangement take, Nota writes the
    /// change as a step on the master Tempo lane (`EngineRecordingMidi.cpp:402-407`).
    fn apply_manual_tempo(
        &mut self,
        mut stamp: Stamp,
        bpm: f64,
        follows: bool,
        ctx: &Context,
    ) -> bool {
        if self.strata_busy() {
            return false;
        }
        // Preserve the same history and count-in tempo changes as a recording tick.
        if follows
            && self.count_in_has_queued_tap()
            && self.workspace.as_ref().is_some_and(|workspace| {
                workspace
                    .session
                    .preview(stamp, &[Command::SetTempo { bpm }])
                    .is_ok()
            })
            && let Some((_, after)) = self.commit_tap_before_edit(ctx)
        {
            stamp = after;
            if !self.take_follows_tempo() {
                return false;
            }
        }
        if follows && self.running_arrangement_take() {
            return self.write_take_tempo(stamp, bpm, ctx);
        }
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
                    self.tempo_changed(before.ok().filter(|_| follows), ctx);
                }
                true
            }
            Err(error) => {
                self.error("Could not edit project", error);
                false
            }
        }
    }

    /// Install the project's new tempo. `followed` is the tempo that a take continues from.
    pub(crate) fn tempo_changed(&mut self, followed: Option<TempoMap>, ctx: &Context) {
        let change = followed.and_then(|before| self.carry_take_tempo(before));
        self.revision_changed_for_graph(ctx, change.unwrap_or(GraphChange::ListenerTempo));
    }

    fn write_take_tempo(&mut self, stamp: Stamp, bpm: f64, ctx: &Context) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let super::Phase::Capturing(capture) = &self.recording.phase else {
            return false;
        };
        let target = bpm.clamp(20.0, 300.0);
        let beat = if capture.follows_graph() {
            self.playback.beat
        } else {
            capture.live_beat(&workspace.song.tempo)
        };
        let was_held = workspace.session.tempo_overridden();
        let current = if capture.follows_graph() {
            Clock::read(workspace, &self.playback).bpm
        } else {
            capture.live_bpm(&workspace.song.tempo)
        };
        if !was_held && (target - current).abs() < 1e-9 {
            return true;
        }
        let manifest = workspace.session.document().manifest();
        let has_lane = tempo_lane(manifest).is_some();
        let before = match workspace.session.playback_tempo() {
            Ok(tempo) => tempo,
            Err(error) => {
                self.error("Could not edit project", error);
                return false;
            }
        };
        let lead = if has_lane {
            let previous_lane = match TempoMap::from_manifest(manifest) {
                Ok(lane) => Arc::new(lane),
                Err(error) => {
                    self.error("Could not edit project", error);
                    return false;
                }
            };
            if was_held {
                LaneLead::Held(previous_lane)
            } else {
                LaneLead::Lane(previous_lane)
            }
        } else {
            LaneLead::Fixed(current.clamp(20.0, 300.0))
        };
        let flat_base = (!has_lane).then_some(current.clamp(20.0, 300.0));
        let Some(workspace) = &mut self.workspace else {
            return false;
        };
        let pass = Pass {
            stamp,
            source: TempoSource::new(&workspace.session),
            values: Vec::new(),
            playback_loop: LoopWrites::new(&workspace.session, beat),
            last_beat: beat,
        };
        match pass.commit_from(&mut workspace.session, beat, target, flat_base) {
            Ok(after) => {
                if after != stamp {
                    let lane = workspace
                        .session
                        .playback_tempo()
                        .ok()
                        .map(|map| TempoLane {
                            map: Arc::new(map),
                            before: lead,
                        });
                    let loss = self.playback.recording_session_loss();
                    let mut change = GraphChange::ListenerTempo;
                    if let super::Phase::Capturing(capture) = &mut self.recording.phase {
                        capture.follow_tempo(&workspace.session, before, lane, loss);
                        if capture.follows_graph() {
                            change = GraphChange::TakeTempo;
                        }
                    }
                    if was_held {
                        self.playback.release_recorded_tempo();
                    }
                    self.revision_changed_for_graph(ctx, change);
                }
                true
            }
            Err(error) => {
                self.error("Could not record tempo", error);
                false
            }
        }
    }
    pub(crate) fn tempo_gesture(
        &mut self,
        mut stamp: Stamp,
        gesture: Option<Gesture>,
        ctx: &Context,
    ) -> bool {
        if gesture.is_some()
            && let Some((before, after)) = self.sync_arrangement_tempo_input(ctx)
            && stamp == before
        {
            stamp = after;
        }
        let follows = self.take_follows_tempo();
        let held = self.recording.busy() && !follows;
        if held || self.modal.is_some() || self.settings.is_open() {
            self.tempo_recording.cancel();
            if held && matches!(gesture, Some(Gesture::Set(_))) {
                let language = self.settings.current.ui_language();
                self.status(language.text(crate::FINISH_RECORDING));
            }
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
        let active = self.tempo_recording.write_armed() && self.playback.playing && !follows;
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
            return self.apply_manual_tempo(stamp, bpm, follows, ctx);
        }

        let beat = self.playback.beat;
        let pass = match drag {
            DragPass::Writing(pass) if !matches!(gesture, Gesture::Set(_)) => Some(pass),
            _ => None,
        };
        let (bpm, finished, changed) = match gesture {
            Gesture::Drag { bpm, changed } => (bpm, false, changed),
            Gesture::Release { bpm, changed } => (bpm, true, changed),
            Gesture::Set(bpm) => (bpm.clamp(20.0, 300.0), true, true),
        };
        if pass.is_none()
            && (!changed
                || (!workspace.session.tempo_overridden()
                    && bpm == workspace.song.tempo.clock_bpm(beat)))
        {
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
        let mut pass = pass.unwrap_or_else(|| Pass::new(&workspace.session, beat));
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
