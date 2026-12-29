// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use super::{Approvals, Device, GrantKey, ProjectSession, Review, Stamp};
use ndms_session::DeviceId;

pub(crate) struct Controls {
    pub(crate) binding: [u8; 32],
    pub(crate) parameters: Vec<Control>,
}

pub(crate) struct Control {
    pub(crate) id: u32,
    pub(crate) slot: u8,
    pub(crate) name: String,
    pub(crate) current: f64,
}

// Coalescing a MIDI burst must not compile the same source for each packet.
// Cache only UI values for the current revision, never approvals, code or PCM.
#[derive(Default)]
struct Picker {
    stamp: Option<Stamp>,
    rows: VecDeque<(Device, Option<Rc<Controls>>)>,
}

impl Review {
    pub(crate) fn controller_parameters(
        session: &ProjectSession,
        device: Device,
    ) -> Option<Rc<Controls>> {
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

    fn controls(session: &ProjectSession, device: Device) -> Option<Controls> {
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
                })
                .collect(),
        })
    }
}

impl Approvals {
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
