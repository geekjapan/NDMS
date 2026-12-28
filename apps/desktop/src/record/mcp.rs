// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_mcp::{
    HostAction, HostOutcome, HostRequest, HostRequestError, RecorderAction, SessionRuntimeView,
    SessionSlotState, SessionSlotView,
};
use ndms_session::SessionTakePlan;

use super::{Intent, Phase, RecordingAction, RecordingState};
use crate::Desktop;

pub(super) struct Authorization {
    request: HostRequest,
    outcome: HostOutcome,
    track: ndms_session::TrackId,
}

impl RecordingState {
    pub(crate) fn share_slot_capture(&self, view: &mut SessionRuntimeView) {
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
                    (view.position_beats - plan.start_beat).max(0.0)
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
        let stamp = workspace.session.stamp();
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let HostAction::Recorder(action) = *request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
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
            if let Some(stop) = stop {
                self.recording_action(stop, ctx);
            }
            request.finish(Ok(HostOutcome::RecorderDone), stamp);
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
            if request.is_cancelled() || request.expected_stamp() != stamp {
                self.stop_slot_capture(Some(track));
                self.recording.cancel_slot_materialization(track);
            } else {
                self.recording.mcp_slots.push(track);
            }
        }
        request.finish(result.map(|()| outcome), stamp);
    }

    pub(super) fn check_mcp_recording_authorization(&mut self) {
        if let Some(authorization) = &self.recording.mcp_authorization
            && (authorization.request.is_cancelled()
                || self.workspace.as_ref().is_none_or(|workspace| {
                    workspace.session.stamp() != authorization.request.expected_stamp()
                }))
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
        if self.recording.mcp_authorization.is_some() {
            self.finish_mcp_authorization(Err(HostRequestError::Denied));
            self.cancel_slot_authorization();
        }
        for track in std::mem::take(&mut self.recording.mcp_slots) {
            self.stop_slot_capture(Some(track));
            self.recording.cancel_slot_materialization(track);
        }
    }
}
