// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::{Weak, mpsc},
};

use eframe::egui::Context;
use ndms_mcp::{
    HostAction, HostOutcome, HostRequest, HostRequestError, RecorderAction, SessionRuntimeView,
    SessionSlotState, SessionSlotView,
};
use ndms_scripts::{BundleScript, ScriptHost};
use ndms_session::{ProjectSession, SessionTakePlan, Stamp, TrackId};

use super::{Intent, Phase, RecordingAction, RecordingState};
use crate::Desktop;

pub(super) struct Authorization {
    request: Request,
    outcome: HostOutcome,
    track: ndms_session::TrackId,
}

/// An approved stop, answered once every take it ended is settled.
pub(super) struct TakeStop {
    request: HostRequest,
    /// The one slot it ends, or `None` for the whole recording.
    track: Option<TrackId>,
    /// Journals of its takes that have not settled yet. Any left at the end were lost.
    takes: Vec<PathBuf>,
    /// It also ends a Strata loop that the project does not hold yet.
    strata: bool,
}

pub(super) enum Request {
    Mcp(Box<HostRequest>),
    Script(Box<ScriptRecorderRequest>),
}

pub(crate) struct ScriptRecorderRequest {
    pub(crate) action: RecorderAction,
    pub(crate) stamp: Stamp,
    pub(crate) snapshot: ScriptRecorderSnapshot,
    pub(crate) lease: Weak<()>,
    pub(crate) host: ScriptHost,
    pub(crate) bundle: BundleScript,
    pub(crate) reply: mpsc::Sender<Result<serde_json::Value, String>>,
}

impl Request {
    pub(super) fn expected_stamp(&self) -> Stamp {
        match self {
            Self::Mcp(request) => request.expected_stamp(),
            Self::Script(request) => request.stamp,
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        match self {
            Self::Mcp(request) => request.is_cancelled(),
            Self::Script(request) => {
                request.lease.strong_count() == 0
                    || !request.host.is_approved(request.bundle.fingerprint())
            }
        }
    }

    pub(super) fn current(&self, session: &ProjectSession) -> bool {
        !self.is_cancelled()
            && self.expected_stamp() == session.stamp()
            && match self {
                Self::Mcp(_) => true,
                Self::Script(request) => request.bundle.verify_session(session).is_ok(),
            }
    }

    pub(super) fn inputs_current(
        &self,
        recording: &RecordingState,
        preferences: &crate::settings::Preferences,
    ) -> bool {
        match self {
            Self::Mcp(_) => true,
            Self::Script(request) => {
                request.snapshot.inputs == recording.input_settings(preferences)
            }
        }
    }

    pub(super) fn finish(self, result: Result<HostOutcome, HostRequestError>, stamp: Stamp) {
        match self {
            Self::Mcp(request) => request.finish(result, stamp),
            Self::Script(request) => {
                let outcome = if request.stamp != stamp {
                    Err(HostRequestError::Disconnected.message().to_owned())
                } else {
                    result
                        .map_err(|error| error.message().to_owned())
                        .and_then(|outcome| request.action.receipt(outcome))
                };
                let _ = request.reply.send(outcome);
            }
        }
    }
}

#[derive(PartialEq)]
pub(crate) struct ScriptRecorderSnapshot {
    pub(crate) epoch: u64,
    inputs: super::Settings,
    slots: Vec<(TrackId, PathBuf)>,
    primary: Option<PathBuf>,
    busy: bool,
    pending: Option<(u64, TrackId, usize)>,
    playing: bool,
}

impl Desktop {
    pub(crate) fn script_recorder_snapshot(&self) -> ScriptRecorderSnapshot {
        ScriptRecorderSnapshot {
            epoch: self.playback.transport_epoch,
            busy: self.recording.busy(),
            pending: match &self.recording.phase {
                Phase::Authorizing(_, _, Intent::Slot { track, scene }) => {
                    Some((self.recording.permission_attempt, *track, *scene))
                }
                _ => self
                    .recording
                    .joining_slot
                    .as_ref()
                    .map(|join| (self.recording.permission_attempt, join.track, join.scene)),
            },
            playing: self.playback.playing,
            inputs: self.recording.input_settings(&self.settings.current),
            slots: self
                .recording
                .live_slot_takes()
                .map(|take| (take.plan.track, take.directory().to_owned()))
                .collect(),
            primary: match &self.recording.phase {
                Phase::Capturing(capture) => Some(capture.directory().to_owned()),
                _ => None,
            },
        }
    }

    pub(crate) fn apply_script_recorder(&mut self, ctx: &Context, request: ScriptRecorderRequest) {
        let action = request.action;
        let stamp = request.stamp;
        let eligible = match action {
            RecorderAction::RecordSlot { track, .. } => {
                !self.recording.busy() || self.recording.can_join_slot(track)
            }
            RecorderAction::RecordScene { .. } => !self.recording.busy(),
            RecorderAction::StopSlot { .. } | RecorderAction::Stop | RecorderAction::RetryTake => {
                true
            }
            _ => false,
        };
        let request = Request::Script(Box::new(request));
        if !eligible {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        self.approve_recording_request(ctx, action, request);
    }
}

impl RecordingState {
    /// The project holds this take, or it ended without any input to add.
    pub(super) fn take_settled(&mut self, journal: &Path) {
        for stop in &mut self.mcp_stops {
            stop.takes.retain(|take| take != journal);
        }
    }

    /// An approved stop ends the Strata loop too, so that its reply can say what was stored.
    pub(crate) fn stops_strata(&self) -> bool {
        self.mcp_stops.iter().any(|stop| stop.strata)
    }

    pub(crate) fn strata_settled(&mut self) {
        for stop in &mut self.mcp_stops {
            stop.strata = false;
        }
    }

    pub(crate) fn share_slot_capture(
        &self,
        session: &ProjectSession,
        view: &mut SessionRuntimeView,
    ) {
        let tempo = session.playback_tempo().ok();
        for take in self
            .live_slot_takes()
            .filter(|take| view.stamp == take.plan.stamp)
        {
            let plan = take.plan;
            view.active_slots
                .retain(|slot| (slot.track, slot.scene) != (plan.track, plan.scene));
            view.active_slots.push(SessionSlotView {
                track: plan.track,
                scene: plan.scene,
                state: if take.pending {
                    SessionSlotState::RecordPending
                } else {
                    SessionSlotState::Recording
                },
                position_beats: if take.pending {
                    0.0
                } else {
                    take.position(tempo.as_ref(), view.position_beats)
                },
            });
        }
    }
}

impl Desktop {
    pub(crate) fn approve_mcp_recording(&mut self, ctx: &Context, request: HostRequest) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let HostAction::Recorder(action) = *request.action() else {
            request.finish(
                Err(HostRequestError::Unavailable),
                workspace.session.stamp(),
            );
            return;
        };
        if action == RecorderAction::StopTransport {
            self.stop_take_for_mcp(ctx, request);
            return;
        }
        self.approve_recording_request(ctx, action, Request::Mcp(Box::new(request)));
    }

    fn stop_take_for_mcp(&mut self, ctx: &Context, request: HostRequest) {
        if request.is_cancelled() || !(self.recording.can_stop() || self.strata_take().is_some()) {
            let stamp = request.expected_stamp();
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        self.await_takes(request, None);
        self.dispatch(crate::Action::Stop, ctx);
        self.finish_mcp_stops();
        ctx.request_repaint();
    }

    fn await_takes(&mut self, request: HostRequest, track: Option<TrackId>) {
        request.begin_landing();
        let takes = self.recording.unsettled_takes(track);
        self.recording.mcp_stops.push(TakeStop {
            request,
            track,
            takes,
            strata: track.is_none() && self.strata_take().is_some(),
        });
    }

    pub(super) fn finish_mcp_stops(&mut self) {
        let Some(stamp) = self.workspace.as_ref().map(|ws| ws.session.stamp()) else {
            self.recording.mcp_stops.clear();
            return;
        };
        let stops = std::mem::take(&mut self.recording.mcp_stops);
        for stop in stops {
            let settling = stop.track.map_or_else(
                || self.recording.capturing() || self.strata_busy(),
                |track| self.recording.slot_unsettled(track),
            );
            if settling {
                self.recording.mcp_stops.push(stop);
                continue;
            }
            let outcome = if !stop.takes.is_empty() {
                Err(HostRequestError::TakeNotAdded)
            } else if stop.strata {
                Err(HostRequestError::LoopNotStored)
            } else {
                Ok(HostOutcome::RecorderDone)
            };
            stop.request.finish_at(outcome, stamp);
        }
    }

    fn approve_recording_request(
        &mut self,
        ctx: &Context,
        action: RecorderAction,
        request: Request,
    ) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        if !request.current(&workspace.session) {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        match action {
            RecorderAction::RetryTake => {
                self.retry_take(Some(request));
                ctx.request_repaint();
                return;
            }
            RecorderAction::SetLoopRecordMode { replace } => {
                let result = self
                    .recording
                    .set_loop_record_mode(replace)
                    .map_err(|_| HostRequestError::Failed);
                if result.is_ok()
                    && let Some(server) = self.mcp.server.as_mut()
                {
                    server.set_loop_record_mode_view(replace);
                }
                request.finish(result.map(|()| HostOutcome::RecorderDone), stamp);
                ctx.request_repaint();
                return;
            }
            _ => (),
        }
        let stop = match action {
            RecorderAction::Stop
                if self.recording.slot_take_in_progress()
                    || self.recording.joining_slot.is_some()
                    || matches!(
                        self.recording.phase,
                        Phase::Authorizing(_, _, Intent::Slot { .. })
                    ) =>
            {
                Some(RecordingAction::Stop)
            }
            RecorderAction::StopSlot { track } => Some(
                if matches!(self.recording.phase, Phase::Authorizing(_, _, Intent::Slot { track: pending, .. }) if pending == track)
                {
                    RecordingAction::Stop
                } else {
                    RecordingAction::StopSlot(track)
                },
            ),
            _ => None,
        };
        if matches!(
            action,
            RecorderAction::Stop | RecorderAction::StopSlot { .. }
        ) {
            let Some(stop) = stop else {
                request.finish(Ok(HostOutcome::RecorderDone), stamp);
                return;
            };
            let track = match action {
                RecorderAction::StopSlot { track } => Some(track),
                _ => None,
            };
            match request {
                Request::Mcp(request) => {
                    self.await_takes(*request, track);
                    self.recording_action(stop, ctx);
                    self.finish_mcp_stops();
                }
                request => {
                    self.recording_action(stop, ctx);
                    request.finish(Ok(HostOutcome::RecorderDone), stamp);
                }
            }
            ctx.request_repaint();
            return;
        }
        if self.recording.mcp_authorization.is_some()
            || self.recording.busy() && !matches!(action, RecorderAction::RecordSlot { .. })
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let (track, scene, outcome) = match action {
            RecorderAction::RecordSlot { track, scene } => {
                (track, scene, HostOutcome::RecorderDone)
            }
            RecorderAction::RecordScene { scene } => {
                let Some(track) =
                    SessionTakePlan::first_armed_empty_track(&workspace.session, scene)
                else {
                    request.finish(Ok(HostOutcome::RecorderTrack(None)), stamp);
                    return;
                };
                (track, scene, HostOutcome::RecorderTrack(Some(track)))
            }
            _ => unreachable!("stop handled above"),
        };
        self.recording.open = true;
        if self.needs_a_chosen_input(track) {
            self.recording.message =
                Some("Select an audio input device in Recording first.".into());
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        match self.authorize_slot(ctx, track, scene) {
            Ok(()) => {
                self.recording.message = None;
                self.recording.mcp_authorization = Some(Authorization {
                    request,
                    outcome,
                    track,
                });
                if !matches!(self.recording.phase, Phase::Authorizing(..))
                    && self.recording.joining_slot.is_none()
                {
                    self.finish_mcp_authorization(Ok(()));
                }
            }
            Err(error) => {
                self.recording.message = Some(error);
                request.finish(Err(HostRequestError::Unavailable), stamp);
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn finish_mcp_authorization(&mut self, result: Result<(), HostRequestError>) {
        let Some(Authorization {
            request,
            outcome,
            track,
        }) = self.recording.mcp_authorization.take()
        else {
            return;
        };
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp())
            .unwrap_or_else(|| request.expected_stamp());
        if result.is_ok() {
            if self
                .workspace
                .as_ref()
                .is_none_or(|workspace| !request.current(&workspace.session))
            {
                self.stop_slot_capture(Some(track));
                self.recording.cancel_slot_materialization(track);
                request.finish(Err(HostRequestError::Disconnected), stamp);
                return;
            }
            if matches!(request, Request::Mcp(_)) {
                self.recording.mcp_slots.push(track);
            }
        }
        request.finish(result.map(|()| outcome), stamp);
    }

    pub(super) fn check_mcp_recording_authorization(&mut self) {
        if let Some(authorization) = &self.recording.mcp_authorization
            && (self
                .workspace
                .as_ref()
                .is_none_or(|workspace| !authorization.request.current(&workspace.session))
                || match &authorization.request {
                    Request::Script(script) => {
                        let live = self.script_recorder_snapshot();
                        live.epoch != script.snapshot.epoch
                            || live.playing != script.snapshot.playing
                            || live.inputs != script.snapshot.inputs
                            || live.slots != script.snapshot.slots
                    }
                    Request::Mcp(_) => false,
                })
        {
            self.finish_mcp_authorization(Err(HostRequestError::Disconnected));
            self.cancel_slot_authorization();
        }
    }

    fn cancel_slot_authorization(&mut self) {
        self.recording.joining_slot = None;
        if matches!(
            self.recording.phase,
            Phase::Authorizing(_, _, Intent::Slot { .. })
        ) {
            self.recording.phase = Phase::Idle;
        }
        self.recording.clear_finished_slot_take();
    }

    pub(crate) fn revoke_mcp_recording(&mut self) {
        if self
            .recording
            .mcp_authorization
            .as_ref()
            .is_some_and(|authorization| matches!(authorization.request, Request::Mcp(_)))
        {
            self.finish_mcp_authorization(Err(HostRequestError::Denied));
            self.cancel_slot_authorization();
        }
        for track in std::mem::take(&mut self.recording.mcp_slots) {
            self.stop_slot_capture(Some(track));
            self.recording.cancel_slot_materialization(track);
        }
    }
}
