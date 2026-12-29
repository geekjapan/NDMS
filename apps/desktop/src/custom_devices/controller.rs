// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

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

impl Device {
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
