// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;

use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, EffectId, NodeId};
use ndms_mcp::{
    DeviceActionReadback, DeviceActionTarget, HostAction, HostRequest, HostRequestError,
};
use ndms_realtime::{Control, SessionOutcome, SessionReceipt, SessionRequestId};
use ndms_session::ProjectSession;

use super::{Playback, stamp};

pub(crate) struct ScriptCommand {
    pub reply: mpsc::Receiver<Result<(), String>>,
    pub permit: ndms_realtime::DeviceActionPermit,
}

pub(super) struct Pending {
    id: SessionRequestId,
    owner: Owner,
}

enum Owner {
    Mcp(Box<HostRequest>),
    Script {
        stamp: ndms_session::Stamp,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
}

impl Pending {
    pub(super) fn poll_permission(
        pending: &mut Option<Self>,
        control: &mut Control,
        session: &ProjectSession,
        unavailable: bool,
    ) {
        let Some(action) = pending.as_ref() else {
            return;
        };
        let expired = match &action.owner {
            Owner::Mcp(request) => {
                request.is_cancelled() || request.expected_stamp() != session.stamp()
            }
            Owner::Script { stamp, .. } => *stamp != session.stamp() || unavailable,
        };
        if expired {
            control.cancel_device_action(action.id);
            if matches!(action.owner, Owner::Script { .. }) {
                *pending = None;
            }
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
                result: BuiltinDeviceOutcome::UtilityGain(gain),
            } => Ok(DeviceActionReadback::UtilityGain { live, gain }),
            SessionOutcome::DeviceAction {
                live,
                result: BuiltinDeviceOutcome::AutoShiftLearn(learned),
            } => Ok(DeviceActionReadback::AutoShiftLearn { live, learned }),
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
        match pending.owner {
            Owner::Mcp(request) => request.finish_device_action(session, result),
            Owner::Script {
                stamp: expected,
                reply,
            } => {
                let applied = expected == session.stamp()
                    && receipt.stamp == stamp(session)
                    && matches!(
                        result,
                        Ok(DeviceActionReadback::State { .. }
                            | DeviceActionReadback::AutoShiftLearn { .. })
                    );
                let _ = reply.try_send(if applied {
                    Ok(())
                } else {
                    Err("The audio graph did not confirm this device command.".into())
                });
            }
        }
        true
    }
}

impl Playback {
    pub(crate) fn submit_device_action(&mut self, session: &ProjectSession, request: HostRequest) {
        let result = self.queue_device_action(session, &request);
        match result {
            Ok(id) => {
                self.device_action = Some(Pending {
                    id,
                    owner: Owner::Mcp(Box::new(request)),
                })
            }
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
        self.queue_action_target(session, target)
    }

    pub(crate) fn script_device_action(
        &mut self,
        session: &ProjectSession,
        track: ndms_session::TrackId,
        slot: usize,
        command: ndms_scripts::ProcessorCommand,
    ) -> Result<ScriptCommand, String> {
        use ndms_scripts::ProcessorCommand;
        if self.external_midi.graph_dirty
            || self
                .output
                .as_ref()
                .is_none_or(|output| output.status().needs_reconnect)
        {
            return Err("Connect audio before sending a device command.".into());
        }
        let track = if track == ndms_session::TrackId::MASTER {
            None
        } else {
            Some(
                session
                    .track_index(track)
                    .ok_or("The device track disappeared.")?,
            )
        };
        let target = match command {
            ProcessorCommand::Audio {
                kind,
                id,
                int_arg,
                float_arg,
            } if ndms_session::DeviceKind::accepts_processor_command(
                kind, id, int_arg, float_arg,
            ) =>
            {
                DeviceActionTarget::Audio {
                    track,
                    slot,
                    kind,
                    action: ndms_effects::DeviceAction {
                        id,
                        index: int_arg,
                        value: float_arg,
                    },
                }
            }
            ProcessorCommand::RestartArp => DeviceActionTarget::RestartArp {
                track: track.ok_or("The master has no Arp.")?,
                slot,
            },
            _ => return Err("This built-in device command is unavailable.".into()),
        };
        let id = self
            .queue_action_target(session, target)
            .map_err(|_| "The audio graph is busy or changed. Review the command again.")?;
        let (reply, result) = mpsc::sync_channel(1);
        self.device_action = Some(Pending {
            id,
            owner: Owner::Script {
                stamp: session.stamp(),
                reply,
            },
        });
        let permit = self
            .output
            .as_mut()
            .expect("command was queued on this output")
            .control()
            .device_action_permit(id);
        Ok(ScriptCommand {
            reply: result,
            permit,
        })
    }

    pub(crate) fn submit_card_action(
        &mut self,
        session: &ProjectSession,
        effect: EffectId,
        kind: u32,
        action: ndms_effects::DeviceAction,
    ) -> Result<SessionRequestId, &'static str> {
        if !ndms_effects::accepts_live_action(kind, action) {
            return Err("This device does not support the selected action.");
        }
        let target = DeviceActionTarget::Audio {
            track: match effect.node {
                NodeId::Track(track) => Some(track),
                NodeId::Master => None,
            },
            slot: effect.slot.ok_or("Unknown audio effect.")?,
            kind,
            action,
        };
        let id = self
            .queue_action_target(session, target)
            .map_err(|_| "The audio graph is not ready. Try again when it is running.")?;
        self.studio_requests
            .insert(id, (kind == 15).then_some(super::StudioRequest::Strata));
        Ok(id)
    }

    pub(crate) fn card_action_pending(&self, id: SessionRequestId) -> bool {
        self.studio_requests.contains_key(&id)
    }

    fn queue_action_target(
        &mut self,
        session: &ProjectSession,
        target: DeviceActionTarget,
    ) -> Result<SessionRequestId, HostRequestError> {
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
                    node: track.map_or(NodeId::Master, NodeId::Track),
                    slot: Some(slot),
                },
            },
        };
        control
            .submit_device_action(target_graph, action)
            .map_err(|_| HostRequestError::Unavailable)
    }

    pub(crate) fn withdraw_mcp_device_action(&mut self) {
        if matches!(
            self.device_action,
            Some(Pending {
                owner: Owner::Mcp(_),
                ..
            })
        ) {
            self.withdraw_device_action();
        }
    }

    pub(crate) fn withdraw_device_action(&mut self) {
        if let Some(action) = self.device_action.take() {
            if let Some(output) = &mut self.output {
                output.control().cancel_device_action(action.id);
            }
            if let Owner::Mcp(request) = action.owner {
                let stamp = request.expected_stamp();
                request.finish(Err(HostRequestError::Disconnected), stamp);
            }
        }
    }
}
