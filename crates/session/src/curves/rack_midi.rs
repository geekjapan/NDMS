// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi_effects::MidiEffectKind;
use ndms_racks::{RackKind, RackState};
use serde_json::Value;

use crate::{DeviceId, SessionError, Snapshot, device, edit::Candidate, rack_edit};

use super::LaneAddress;

pub(super) struct RackMidiLane {
    pub chain: usize,
    pub slot: usize,
    pub before: f64,
}

pub(super) fn control(
    state: &RackState,
    chain: usize,
    slot: usize,
    param: usize,
) -> Option<((f64, f64), f64)> {
    if !matches!(state.kind, RackKind::Midi | RackKind::Instrument) {
        return None;
    }
    let leaf = state.chains.get(chain)?.midi.get(slot)?;
    if !leaf.payload.bytes()?.is_empty() {
        return None;
    }
    let effect = *MidiEffectKind::ALL.get(usize::try_from(leaf.kind).ok()?)?;
    if !effect.automation_parameter_supported(param) {
        return None;
    }
    let p = effect.param(param)?;
    // Rack prefixes retain the constructor defaults, including legacy short presets.
    let current = leaf.params.get(param).copied().unwrap_or(p.default);
    Some(((f64::from(p.min), f64::from(p.max)), f64::from(current)))
}

impl RackMidiLane {
    pub fn matches(lane: &Value, chain: usize, slot: usize) -> bool {
        lane["chain"].as_u64() == Some(chain as u64)
            && lane["slot"]
                .as_i64()
                .and_then(|raw| (-1000_i64).checked_sub(raw))
                .and_then(|v| usize::try_from(v).ok())
                == Some(slot)
            && lane["pluginParamId"].is_null()
    }

    pub fn recordable(
        snapshot: &Snapshot,
        rack: DeviceId,
        chain: usize,
        slot: usize,
        param: usize,
    ) -> bool {
        rack_edit::read(
            &snapshot.document,
            &snapshot.ids,
            rack,
            &mut Default::default(),
        )
        .ok()
        .and_then(|state| control(&state, chain, slot, param))
        .is_some()
    }

    pub fn address(
        edit: &Candidate<'_>,
        rack: DeviceId,
        chain: usize,
        slot: usize,
        param: usize,
    ) -> Result<LaneAddress, SessionError> {
        let position = device::position(edit, rack)?;
        let state = rack_edit::read_at(&edit.document, device::get(edit, position), position)?;
        let (range, before) = control(&state, chain, slot, param).ok_or(
            SessionError::InvalidEdit("invalid rack MIDI automation target"),
        )?;
        Ok(LaneAddress {
            child: None,
            track: Some(position.track),
            kind: 4,
            device: i64::from(rack_edit::host(position)?),
            param: param as i64,
            range,
            parameter_id: None,
            custom_before: None,
            rack_midi: Some(Self {
                chain,
                slot,
                before,
            }),
        })
    }
}
