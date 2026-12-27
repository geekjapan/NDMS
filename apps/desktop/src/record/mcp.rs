// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_mcp::{
    HostAction, HostOutcome, HostRequest, HostRequestError, RecorderAction, SessionRuntimeView,
    SessionSlotState, SessionSlotView,
};
use ndms_session::{SessionTakePlan, TrackId};

use super::{Intent, Phase, RecordingAction, RecordingState};
use crate::Desktop;

pub(super) struct Authorization {
    request: HostRequest,
    outcome: HostOutcome,
}

impl RecordingState {
    pub(crate) fn share_slot_capture(&self, view: &mut SessionRuntimeView) {
        let Some(active) = &self.active_slot else {
            return;
        };
        let Phase::Capturing(capture) = &self.phase else {
            return;
        };
        if view.stamp != active.plan.stamp || active.cancelled || capture.stopping() {
            return;
        }
        let plan = active.plan;
        let waiting = capture.before_start();
        view.active_slots
            .retain(|slot| (slot.track, slot.scene) != (plan.track, plan.scene));
        view.active_slots.push(SessionSlotView {
            track: plan.track,
            scene: plan.scene,
            state: if waiting {
                SessionSlotState::RecordPending
            } else {
                SessionSlotState::Recording
            },
            position_beats: if waiting {
                0.0
            } else {
                (view.position_beats - plan.start_beat).max(0.0)
            },
        });
    }

    fn slot_track(&self) -> Option<TrackId> {
        if let Phase::Authorizing(_, _, Intent::Slot { track, .. }) = self.phase {
            return Some(track);
        }
        self.active_slot.as_ref().map(|slot| slot.plan.track)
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
        if matches!(
            action,
            RecorderAction::Stop | RecorderAction::StopSlot { .. }
        ) {
            if self.recording.slot_track().is_some_and(|track| {
                matches!(action, RecorderAction::Stop)
                    || matches!(action, RecorderAction::StopSlot { track: target } if target == track)
            }) {
                self.recording_action(RecordingAction::Stop, ctx);
            }
            request.finish(Ok(HostOutcome::RecorderDone), stamp);
            return;
        }
        if self.recording.busy() {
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
        match self.authorize_recording(ctx, Intent::Slot { track, scene }) {
            Ok(()) => {
                self.recording.message = None;
                self.recording.mcp_authorization = Some(Authorization { request, outcome });
                if !matches!(self.recording.phase, Phase::Authorizing(..)) {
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
        let Some(Authorization { request, outcome }) = self.recording.mcp_authorization.take()
        else {
            return;
        };
        let stamp = self
            .workspace
            .as_ref()
            .map(|workspace| workspace.session.stamp())
            .unwrap_or_else(|| request.expected_stamp());
        if result.is_ok() {
            self.recording.mcp_active = true;
            if request.is_cancelled() || request.expected_stamp() != stamp {
                self.revoke_mcp_recording();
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
            self.recording.phase = Phase::Idle;
        }
    }

    pub(crate) fn revoke_mcp_recording(&mut self) {
        if self.recording.mcp_authorization.is_some() {
            self.finish_mcp_authorization(Err(HostRequestError::Denied));
            self.recording.phase = Phase::Idle;
        }
        if self.recording.mcp_active {
            self.recording.mcp_active = false;
            self.stop_slot_capture(None);
            if let Some(active) = &mut self.recording.active_slot {
                active.cancelled = true;
            }
        }
    }
}
