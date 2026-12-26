// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, EffectId, NodeId};
use ndms_mcp::{
    DeviceActionReadback, DeviceActionTarget, HostAction, HostRequest, HostRequestError,
};
use ndms_realtime::{Control, SessionOutcome, SessionReceipt, SessionRequestId};
use ndms_session::ProjectSession;

use super::{Playback, stamp};

pub(super) struct Pending {
    id: SessionRequestId,
    request: HostRequest,
}

impl Pending {
    pub(super) fn cancel_if_stale(&self, control: &mut Control, session: &ProjectSession) {
        if self.request.is_cancelled() || self.request.expected_stamp() != session.stamp() {
            control.cancel_device_action(self.id);
        }
    }

    pub(super) fn finish_if_matched(
        pending: &mut Option<Self>,
        session: &mut ProjectSession,
        receipt: SessionReceipt,
    ) -> bool {
        if !pending
            .as_ref()
            .is_some_and(|request| request.id == receipt.id)
        {
            return false;
        }
        let pending = pending.take().expect("matching action request");
        let result = match receipt.outcome {
            SessionOutcome::DeviceAction {
                live,
                result: BuiltinDeviceOutcome::Applied,
            } => Ok(DeviceActionReadback::State { live }),
            SessionOutcome::DeviceAction {
                live,
                result: BuiltinDeviceOutcome::LevelMeasurement(measurement),
            } => Ok(DeviceActionReadback::Level { live, measurement }),
            SessionOutcome::DeviceAction {
                result: BuiltinDeviceOutcome::Unmeasured,
                ..
            } => Err(HostRequestError::NoLevelMeasurement),
            SessionOutcome::Closed | SessionOutcome::Stale | SessionOutcome::Superseded => {
                Err(HostRequestError::Disconnected)
            }
            _ => Err(HostRequestError::Unavailable),
        };
        pending.request.finish_device_action(session, result);
        true
    }
}

impl Playback {
    pub(crate) fn submit_device_action(&mut self, session: &ProjectSession, request: HostRequest) {
        let result = self.queue_device_action(session, &request);
        match result {
            Ok(id) => self.device_action = Some(Pending { id, request }),
            Err(error) => request.finish(Err(error), session.stamp()),
        }
    }

    fn queue_device_action(
        &mut self,
        session: &ProjectSession,
        request: &HostRequest,
    ) -> Result<SessionRequestId, HostRequestError> {
        if request.is_cancelled() || request.expected_stamp() != session.stamp() {
            return Err(HostRequestError::Disconnected);
        }
        let HostAction::DeviceAction(action) = request.action() else {
            return Err(HostRequestError::Denied);
        };
        let target = action
            .target(session)
            .map_err(|_| HostRequestError::Unavailable)?;
        let target_graph = stamp(session);
        let control = self
            .output
            .as_mut()
            .filter(|_| !self.preparing)
            .ok_or(HostRequestError::Unavailable)?
            .control();
        let graph = control.snapshot();
        if graph.stamp != target_graph || graph.closed || graph.faulted || graph.render_faulted {
            return Err(HostRequestError::Unavailable);
        }
        let action = match target {
            DeviceActionTarget::Audio {
                track,
                slot,
                kind,
                action,
            } => BuiltinDeviceAction::Audio {
                effect: EffectId {
                    node: track.map_or(NodeId::Master, NodeId::Track),
                    slot: Some(slot),
                },
                kind,
                action,
            },
            DeviceActionTarget::RestartArp { track, slot } => {
                BuiltinDeviceAction::RestartArp { track, slot }
            }
            DeviceActionTarget::MatchLevel { track, slot } => BuiltinDeviceAction::MeasureLevel {
                effect: EffectId {
                    node: NodeId::Track(track),
                    slot: Some(slot),
                },
            },
        };
        control
            .submit_device_action(target_graph, action)
            .map_err(|_| HostRequestError::Unavailable)
    }

    pub(crate) fn withdraw_device_action(&mut self) {
        if let Some(action) = self.device_action.take() {
            if let Some(output) = &mut self.output {
                output.control().cancel_device_action(action.id);
            }
            let stamp = action.request.expected_stamp();
            action
                .request
                .finish(Err(HostRequestError::Disconnected), stamp);
        }
    }
}
