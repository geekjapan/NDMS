// SPDX-License-Identifier: AGPL-3.0-only

//! Plug-in parameters in racks that were written past their macro.

use std::sync::Arc;

use serde_json::{Value, json};

use super::hosted::RackHostedAddress;
use crate::{DeviceId, ProjectSession, SessionError};

/// A parameter that keeps its written value until the macro over it moves. Nota moves a target
/// only when its macro gives a new value (RackCore.cpp:333). A song that is opened again starts
/// from its macros (RackState.cpp:332), so the project does not store this.
#[derive(Clone, Debug)]
pub(crate) struct DirectParameter {
    rack: DeviceId,
    device: DeviceId,
    parameter: usize,
    /// What the macros gave when the parameter was written.
    driven: Vec<f32>,
    state: Arc<[u8]>,
}

struct Driven {
    address: RackHostedAddress,
    state: Arc<[u8]>,
    values: Vec<f32>,
}

impl ProjectSession {
    /// What the macros of a rack give one parameter of a plug-in inside it.
    fn driven_parameter(
        &self,
        rack: DeviceId,
        device: DeviceId,
        parameter: usize,
    ) -> Option<Driven> {
        let (address, state) = self.rack_hosted_leaf(rack, device)?;
        let root = self.rack_state(rack).ok()?;
        let inner = match address.drum {
            Some(drum) => root.chains.get(drum)?.instrument.payload.rack()?,
            None => &root,
        };
        let target = (
            i32::try_from(address.chain).ok()?,
            address
                .slot
                .map_or(Some(-1), |slot| i32::try_from(slot).ok())?,
            i32::try_from(parameter).ok()?,
        );
        let values = inner
            .mappings
            .iter()
            .filter(|mapping| (mapping.chain, mapping.device, mapping.parameter) == target)
            .map(|mapping| {
                let knob = inner.macro_values.get(mapping.macro_index as usize)?;
                Some(mapping.value(*knob))
            })
            .collect::<Option<Vec<_>>>()?;
        (!values.is_empty()).then_some(Driven {
            address,
            state,
            values,
        })
    }

    /// Keeps parameters at the values that were just written, although macros drive them.
    pub fn keep_direct_parameters(
        &mut self,
        rack: DeviceId,
        device: DeviceId,
        parameters: impl IntoIterator<Item = usize>,
    ) -> Result<(), SessionError> {
        let mut kept = false;
        for parameter in parameters {
            let Some(driven) = self.driven_parameter(rack, device, parameter) else {
                continue;
            };
            self.direct_parameters.retain(|held| {
                (held.rack, held.device, held.parameter) != (rack, device, parameter)
            });
            self.direct_parameters.push(DirectParameter {
                rack,
                device,
                parameter,
                driven: driven.values,
                state: driven.state,
            });
            kept = true;
        }
        if kept {
            // The saved state may be the same as before. Playback still has to follow it.
            self.stamp.revision = self.next_revision()?;
        }
        Ok(())
    }

    /// Whether a parameter still has the value that was written past its macro.
    pub fn keeps_direct_parameter(
        &self,
        rack: DeviceId,
        device: DeviceId,
        parameter: usize,
    ) -> bool {
        self.direct_parameters
            .iter()
            .filter(|held| (held.rack, held.device, held.parameter) == (rack, device, parameter))
            .any(|held| self.direct_address(held).is_some())
    }

    fn direct_address(&self, held: &DirectParameter) -> Option<RackHostedAddress> {
        self.driven_parameter(held.rack, held.device, held.parameter)
            .filter(|driven| driven.values == held.driven)
            .map(|driven| driven.address)
    }

    /// Forgets the parameters whose macro moved or lost them.
    pub(crate) fn prune_direct_parameters(&mut self) {
        let mut held = std::mem::take(&mut self.direct_parameters);
        held.retain_mut(|held| {
            let driven = self.driven_parameter(held.rack, held.device, held.parameter);
            let Some(driven) = driven.filter(|driven| driven.values == held.driven) else {
                return false;
            };
            held.state = driven.state;
            true
        });
        self.direct_parameters = held;
    }

    /// An undo step that brings back another plug-in state loads the rack, and its macros win.
    pub(crate) fn drop_reloaded_parameters(&mut self) {
        let mut held = std::mem::take(&mut self.direct_parameters);
        held.retain(|held| {
            self.rack_hosted_leaf(held.rack, held.device)
                .is_some_and(|(_, state)| state == held.state)
        });
        self.direct_parameters = held;
    }

    /// Tells the graph which parameters start from the plug-in state and not from their macro.
    pub(crate) fn mark_direct_parameters(&self, manifest: &mut Value) {
        for held in &self.direct_parameters {
            let Some(address) = self.direct_address(held) else {
                continue;
            };
            let Ok(position) = crate::device::Location::resolve(&self.current.ids, held.rack)
            else {
                continue;
            };
            let row = position.node_mut(manifest);
            if !row["directParameters"].is_array() {
                row["directParameters"] = json!([]);
            }
            if let Some(rows) = row["directParameters"].as_array_mut() {
                rows.push(json!({
                    "drum": address.drum, "chain": address.chain, "slot": address.slot,
                    "parameter": held.parameter,
                }));
            }
        }
    }
}
