// SPDX-License-Identifier: AGPL-3.0-only
// Device action wire contract adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{DeviceAction, LevelMeasurement};
use ndms_session::{Command as Edit, DeviceKind, ProjectSession};

mod level;

use super::{DeviceRef, Value, builtin_kind, identity, json, state};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    Numbered(DeviceAction),
    RestartArp,
    MatchLevel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceActionRequest {
    device: DeviceRef,
    master: bool,
    command: Command,
}

/// Address and built-in kind checked against the owner's current project stamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeviceActionTarget {
    Audio {
        track: Option<usize>,
        slot: usize,
        kind: u32,
        action: DeviceAction,
    },
    RestartArp {
        track: usize,
        slot: usize,
    },
    MatchLevel {
        track: usize,
        slot: usize,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceActionReadback {
    State {
        live: bool,
    },
    UtilityGain {
        live: bool,
        gain: Option<ndms_effects::UtilityGain>,
    },
    AutoShiftLearn {
        live: bool,
        learned: Option<ndms_effects::AutoShiftKey>,
    },
    Level {
        live: bool,
        measurement: LevelMeasurement,
    },
}

impl DeviceActionRequest {
    pub(crate) fn parse(args: &Value) -> Result<Self, String> {
        let device: DeviceRef = serde_json::from_value(args["device"].clone())
            .map_err(|_| "device requires track, chain and an optional index or rack")?;
        if device.rack.is_some() {
            return Err("Device actions require a top-level built-in device".into());
        }
        let value = args["floatArg"].as_f64().unwrap_or(0.0) as f32;
        if !value.is_finite() {
            return Err("floatArg must be a finite single-precision number".into());
        }
        let index = integer(args, "intArg")?.unwrap_or_default();
        let command = match (args["action"].as_str(), integer(args, "id")?) {
            (Some(name), None) if name.eq_ignore_ascii_case("restart") => Command::RestartArp,
            (Some(name), None) if name.eq_ignore_ascii_case("match") => Command::MatchLevel,
            (Some(_), None) => {
                return Err("Unknown device action. See describe_device actions.".into());
            }
            (None, Some(id)) => Command::Numbered(DeviceAction {
                id: u32::try_from(id).map_err(|_| "id must be nonnegative")?,
                index,
                value,
            }),
            _ => return Err("Supply exactly one of action and id".into()),
        };
        Ok(Self {
            device,
            master: args["device"]["track"] == 0,
            command,
        })
    }

    fn resolve(self, session: &ProjectSession) -> Result<(DeviceActionTarget, &Value), String> {
        let slot =
            usize::try_from(self.device.index).map_err(|_| "device.index must be nonnegative")?;
        let manifest = session.document().manifest();
        let family = self.device.chain;
        let track = if self.master {
            if family != DeviceKind::Audio {
                return Err("The master has only audio inserts".into());
            }
            None
        } else {
            Some(
                session
                    .track_index(self.device.track)
                    .ok_or("Unknown device.track")?,
            )
        };
        let owner = track.map_or(&manifest["master"], |track| &manifest["tracks"][track]);
        let node = owner[super::chain(family)]
            .get(slot)
            .filter(|value| value.is_object())
            .ok_or("Unknown device address")?;
        if !node["pluginId"].is_null() || node["bypassed"] == true {
            return Err("Device actions require an enabled built-in".into());
        }
        let kind = builtin_kind(node, family)
            .and_then(|kind| u32::try_from(kind).ok())
            .ok_or("Invalid built-in device kind")?;
        let target = match (self.command, family, track, kind) {
            (Command::RestartArp, DeviceKind::Midi, Some(track), 0) => {
                DeviceActionTarget::RestartArp { track, slot }
            }
            (
                Command::MatchLevel | Command::Numbered(DeviceAction { id: 1, .. }),
                DeviceKind::Audio,
                Some(track),
                18,
            ) => DeviceActionTarget::MatchLevel { track, slot },
            (
                Command::MatchLevel | Command::Numbered(DeviceAction { id: 1, .. }),
                DeviceKind::Audio,
                None,
                18,
            ) => {
                return Err("Matching a master insert is unavailable".into());
            }
            (Command::Numbered(action), DeviceKind::Audio, _, _)
                if ndms_effects::accepts_builtin_action(kind, action) =>
            {
                DeviceActionTarget::Audio {
                    track,
                    slot,
                    kind,
                    action,
                }
            }
            _ => return Err("Action or arguments are unsupported for this built-in".into()),
        };
        Ok((target, node))
    }

    pub fn target(self, session: &ProjectSession) -> Result<DeviceActionTarget, String> {
        self.resolve(session).map(|(target, _)| target)
    }

    fn finish(
        self,
        session: &mut ProjectSession,
        readback: DeviceActionReadback,
        request: &crate::HostRequest,
    ) -> Result<Value, String> {
        let (target, node) = self.resolve(session)?;
        let (family, kind) = match target {
            DeviceActionTarget::Audio { kind, .. } => (DeviceKind::Audio, kind as i32),
            DeviceActionTarget::RestartArp { .. } => {
                let DeviceActionReadback::State { live } = readback else {
                    return Err("Expected an Arp restart receipt".into());
                };
                let host = request
                    .publications
                    .lock()
                    .expect("MCP catalog lock")
                    .host
                    .clone();
                return super::resolve(self.device, session)?
                    .observe_midi(session, host.midi_effects.as_ref())
                    .state(
                        false,
                        crate::TransportView {
                            playing: live,
                            ..Default::default()
                        },
                        &[],
                        None,
                        session,
                        &host,
                    );
            }
            DeviceActionTarget::MatchLevel { .. } => (DeviceKind::Audio, 18),
        };
        let mut description = identity(family, kind, node["name"].as_str());
        let _ = profile(&mut description, family, kind);
        match (target, readback) {
            (
                DeviceActionTarget::Audio {
                    track,
                    slot,
                    kind: 4,
                    action: DeviceAction { id: 0, .. },
                },
                DeviceActionReadback::UtilityGain { live, gain },
            ) => {
                let gain = gain.ok_or("Nota Utility has no measurement above −70 dB to match")?;
                let id = session
                    .device_id(self.device.track, DeviceKind::Audio, slot)
                    .ok_or("The measured Nota Utility is no longer present")?;
                if track.is_none() {
                    session
                        .set_master_utility_gain(session.stamp(), id, gain)
                        .map_err(super::session_error)?;
                } else if node["params"][0].as_f64().unwrap_or_default() as f32 != gain.db() {
                    session
                        .apply(
                            session.stamp(),
                            &[Edit::SetDeviceParameter {
                                device: id,
                                index: 0,
                                value: f64::from(gain.db()),
                            }],
                        )
                        .map_err(super::session_error)?;
                }
                let resolved = super::resolve(self.device, session)?;
                let mut device = state(description, None, live);
                super::text::read(
                    &mut device,
                    &resolved,
                    session.document(),
                    session,
                    &[],
                    None,
                );
                Ok(device)
            }
            (
                DeviceActionTarget::MatchLevel { track, slot },
                DeviceActionReadback::Level { live, measurement },
            ) => {
                let (mut params, scope) = measurement.values();
                if !params.iter().chain(&scope).all(|value| value.is_finite())
                    || !params.iter().all(|value| (0.0..=1.0).contains(value))
                    || scope[18] < 0.5
                {
                    return Err("Nota Level has no valid measurement to match".into());
                }
                let max = f64::from(params[6]) * 24.0;
                let trim = (f64::from(params[3]) - 0.5) * 24.0;
                let gain = (f64::from(scope[3]) - f64::from(scope[9]) - trim).clamp(-max, max);
                let named = self.command == Command::MatchLevel;
                let gain = if named {
                    (gain * 10.0).round_ties_even() / 10.0
                } else {
                    gain
                };
                params[9] = (0.5 + gain / 48.0) as f32;
                params[2] = 0.0;
                let reference = super::sidechain_source(node, session).2;
                let id = session
                    .track_id(track)
                    .and_then(|track| session.device_id(track, DeviceKind::Audio, slot))
                    .ok_or("The measured Nota Level is no longer present")?;
                let result = level::readout(params, scope, reference);
                session
                    .apply(
                        session.stamp(),
                        &[
                            Edit::SetDeviceParameter {
                                device: id,
                                index: 9,
                                value: f64::from(params[9]),
                            },
                            Edit::SetDeviceParameter {
                                device: id,
                                index: 2,
                                value: 0.0,
                            },
                        ],
                    )
                    .map_err(super::session_error)?;
                if named {
                    Ok(result)
                } else {
                    let mut device = state(description, None, live);
                    device["summary"] = result["summary"].clone();
                    device["reading"] = result["live"].clone();
                    device["readouts"] = result;
                    Ok(device)
                }
            }
            (
                DeviceActionTarget::Audio {
                    slot,
                    kind: 10,
                    action: DeviceAction { id: 1, index, .. },
                    ..
                },
                DeviceActionReadback::AutoShiftLearn { live, learned },
            ) if !matches!(index, 1 | 2) => {
                if let Some(learned) = learned {
                    let id = session
                        .device_id(self.device.track, DeviceKind::Audio, slot)
                        .ok_or("The learned Nota Auto Shift is no longer present")?;
                    let mut edits = vec![
                        Edit::SetDeviceParameter {
                            device: id,
                            index: 0,
                            value: f64::from(learned.key) / 11.0,
                        },
                        Edit::SetDeviceParameter {
                            device: id,
                            index: 1,
                            value: f64::from(learned.scale) * 0.25,
                        },
                        Edit::SetDeviceParameter {
                            device: id,
                            index: 17,
                            value: 0.0,
                        },
                    ];
                    if learned.manual {
                        edits.push(Edit::SetDeviceParameter {
                            device: id,
                            index: 8,
                            value: 0.5,
                        });
                    }
                    session
                        .apply(session.stamp(), &edits)
                        .map_err(super::session_error)?;
                }
                let resolved = super::resolve(self.device, session)?;
                let mut device = state(description, None, live);
                super::text::read(
                    &mut device,
                    &resolved,
                    session.document(),
                    session,
                    &[],
                    None,
                );
                Ok(device)
            }
            (
                DeviceActionTarget::Audio {
                    kind: 10,
                    action: DeviceAction { id: 1, index, .. },
                    ..
                },
                _,
            ) if !matches!(index, 1 | 2) => {
                Err("The owner did not return the requested device action receipt".into())
            }
            (
                DeviceActionTarget::Audio {
                    kind: 4,
                    action: DeviceAction { id: 0, .. },
                    ..
                },
                _,
            )
            | (_, DeviceActionReadback::UtilityGain { .. })
            | (_, DeviceActionReadback::AutoShiftLearn { .. })
            | (DeviceActionTarget::MatchLevel { .. }, _)
            | (_, DeviceActionReadback::Level { .. }) => {
                Err("The owner did not return the requested device action receipt".into())
            }
            (_, DeviceActionReadback::State { live }) => Ok(state(description, None, live)),
        }
    }
}

impl crate::HostRequest {
    /// Return the device state only after the prepared processor accepts the command.
    pub fn finish_device_action(
        self,
        session: &mut ProjectSession,
        outcome: Result<DeviceActionReadback, crate::HostRequestError>,
    ) {
        let stamp = session.stamp();
        let result = if stamp != self.expected_stamp() || self.is_cancelled() {
            Err(crate::HostRequestError::Disconnected.message().into())
        } else if let crate::HostAction::DeviceAction(action) = self.action() {
            outcome
                .map_err(|error| error.message().to_owned())
                .and_then(|readback| action.finish(session, readback, &self))
        } else {
            Err(crate::HostRequestError::Denied.message().into())
        };
        let current = session.stamp();
        let _ = self.reply.send(crate::protocol::tool_response(
            self.rpc_id,
            result,
            Some(current),
        ));
        if current != stamp {
            *self.owner_stamp.lock().expect("MCP stamp lock") = Some(current);
        }
    }
}

fn integer(args: &Value, key: &str) -> Result<Option<i32>, String> {
    if args[key].is_null() {
        return Ok(None);
    }
    args[key]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .map(Some)
        .ok_or_else(|| format!("{key} must be a signed 32-bit integer"))
}

pub(super) fn profile(identity: &mut Value, family: DeviceKind, kind: i32) -> Value {
    let (slug, name, description) = match (family, kind) {
        (DeviceKind::Audio, 18) => ("nota-level", "match", level::MATCH_DESCRIPTION),
        _ => return Value::Null,
    };
    identity["profile"] = json!(slug);
    identity["profileVersion"] = json!(1);
    json!({
        "slug":slug, "version":1, "guide":null, "setGuide":null,
        "values":[], "parts":[], "readouts":[], "readOptions":[],
        "actions":[{"name":name,"description":description}]
    })
}

pub(super) fn numbered(kind: i32) -> Vec<Value> {
    u32::try_from(kind)
        .ok()
        .into_iter()
        .flat_map(ndms_effects::builtin_actions)
        .enumerate()
        .filter(|(_, description)| !description.is_empty())
        .map(|(id, description)| json!({"id":id,"description":description}))
        .collect()
}
