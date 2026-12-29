// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Id};
use ndms_engine::custom::CustomTelemetry;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use super::{Approvals, Device, GrantKey, ProjectSession, Review, Stamp, Target};
use ndms_session::{AutomationLaneKey, DeviceId, DeviceKind};

pub(crate) struct Controls {
    pub(crate) binding: [u8; 32],
    pub(crate) parameters: Vec<Control>,
}

pub(crate) struct Control {
    pub(crate) id: u32,
    pub(crate) slot: u8,
    pub(crate) name: String,
    pub(crate) current: f64,
    pub(crate) levels: u16,
}

impl Controls {
    pub(crate) fn instrument_slot(&self, id: &str) -> Option<usize> {
        let parameter = self.parameters.iter().find(|p| p.name == id).or_else(|| {
            let slot = id.strip_prefix("slot")?.parse::<u8>().ok()?;
            self.parameters.iter().find(|p| p.slot == slot)
        })?;
        Some(usize::from(parameter.slot))
    }
}

#[derive(Clone)]
struct Readback {
    pass: u64,
    stamp: Stamp,
    telemetry: Weak<CustomTelemetry>,
}

fn readback_id(id: DeviceId) -> Id {
    Id::new(("custom-parameter-readback", id))
}

impl Device {
    pub(crate) fn live_parameter(
        self,
        ctx: &Context,
        session: &ProjectSession,
        slot: u8,
    ) -> Option<f64> {
        let source = ctx.data(|data| data.get_temp::<Readback>(readback_id(self.id)))?;
        if source.pass != ctx.cumulative_pass_nr() || source.stamp != session.stamp() {
            return None;
        }
        let telemetry = source.telemetry.upgrade()?;
        if let Some(value) = telemetry.touched_parameter(slot) {
            return Some(f64::from(value));
        }
        let value = telemetry.automated_parameter(slot)?;
        let key = self.automation_key(session, slot)?;
        let (Some(_), None) =
            crate::control_automation::lane_status(session, Some(self.track), |lane| {
                if self.stage == DeviceKind::Instrument {
                    crate::control_automation::named_slot(lane, -1)
                        && lane["pluginParamId"].as_str().and_then(|id| {
                            Review::controller_parameters(session, self)?.instrument_slot(id)
                        }) == Some(usize::from(slot))
                } else {
                    AutomationLaneKey::from_lane(lane) == Some(key)
                }
            })?
        else {
            return None;
        };
        Some(f64::from(value))
    }

    pub(crate) fn automation_key(
        self,
        session: &ProjectSession,
        parameter: u8,
    ) -> Option<AutomationLaneKey> {
        let (super::Row::Track { slot, .. }, _) = super::resolve(session, self.into())? else {
            return None;
        };
        let param = i64::from(parameter);
        Some(match self.stage {
            DeviceKind::Audio => AutomationLaneKey(2, slot as i64, param),
            DeviceKind::Midi => AutomationLaneKey(4, slot as i64, param),
            DeviceKind::Instrument => AutomationLaneKey(2, -1, param),
        })
    }
}

// Coalescing a MIDI burst must not compile the same source for each packet.
// Cache only UI values for the current revision, never approvals, code or PCM.
#[derive(Default)]
struct Picker {
    stamp: Option<Stamp>,
    rows: VecDeque<(Target, Option<Rc<Controls>>)>,
}

impl Review {
    pub(crate) fn controller_parameters(
        session: &ProjectSession,
        device: impl Into<Target>,
    ) -> Option<Rc<Controls>> {
        let device = device.into();
        thread_local! {
            static PICKER: RefCell<Picker> = RefCell::default();
        }
        PICKER.with_borrow_mut(|picker| {
            if picker.stamp != Some(session.stamp()) {
                picker.rows.clear();
                picker.stamp = Some(session.stamp());
            }
            if let Some((_, controls)) = picker.rows.iter().find(|(target, _)| *target == device) {
                return controls.clone();
            }
            let controls = Self::controls(session, device).map(Rc::new);
            if picker.rows.len() == 32 {
                picker.rows.pop_front();
            }
            picker.rows.push_back((device, controls.clone()));
            controls
        })
    }

    fn controls(session: &ProjectSession, device: Target) -> Option<Controls> {
        let review = Self::read(session, device).ok()?;
        let program = review.validation.as_ref().ok()?;
        if program.source_fingerprint != review.identity.program {
            return None;
        }
        Some(Controls {
            binding: review.key().ok()?.binding,
            parameters: program
                .parameters
                .iter()
                .map(|p| Control {
                    id: p.id,
                    slot: p.slot,
                    name: p.name.clone(),
                    current: review.normalized(p),
                    levels: match p.curve {
                        ndms_custom::Curve::Toggle => 2,
                        ndms_custom::Curve::Stepped => (p.maximum - p.minimum + 1.) as u16,
                        _ => 0,
                    },
                })
                .collect(),
        })
    }
}

impl Approvals {
    // An open card can follow playback even if its source inspector is closed.
    pub(crate) fn publish_readbacks(&self, ctx: &Context) {
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|data| {
            for (key, grant) in &self.active {
                if let GrantKey::Track(id) = key {
                    data.insert_temp(
                        readback_id(*id),
                        Readback {
                            pass,
                            stamp: grant.source_stamp,
                            telemetry: Arc::downgrade(&grant.telemetry),
                        },
                    );
                }
            }
        });
    }

    pub(crate) fn preview_parameters<'a>(
        &self,
        stamp: Stamp,
        commands: impl Iterator<Item = &'a ndms_session::Command> + Clone,
    ) {
        for (key, grant) in &self.active {
            let GrantKey::Track(id) = key else { continue };
            grant
                .telemetry
                .preview_parameters(commands.clone().filter_map(|command| {
                    let ndms_session::Command::SetCustomDeviceParameter {
                        device,
                        parameter_id,
                        normalized,
                    } = command
                    else {
                        return None;
                    };
                    if id != device || grant.source_stamp != stamp {
                        return None;
                    }
                    let p = grant
                        .program
                        .parameters()
                        .iter()
                        .find(|p| p.id == *parameter_id)?;
                    Some((p.slot, *normalized))
                }));
        }
    }

    pub(crate) fn allows_controller_parameter(
        &self,
        session: &ProjectSession,
        id: DeviceId,
        parameter: u32,
    ) -> bool {
        let Some(grant) = self.active.get(&GrantKey::Track(id)) else {
            return false;
        };
        let super::Target::Track(device) = grant.review.target else {
            return false;
        };
        grant.source_stamp == session.stamp()
            && grant.program.parameters().iter().any(|p| p.id == parameter)
            // An approved device can still be waiting for its first renderer
            // while stopped. Only the untrusted fault closes the grant here.
            && grant.telemetry.fault().0 != 3
            && grant.review.matches(session)
            && Review::controller_parameters(session, device)
                .is_some_and(|controls| controls.binding == grant.key.binding)
    }
}
