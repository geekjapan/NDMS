// SPDX-License-Identifier: AGPL-3.0-only
// Rack editing and wire addresses follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod chain;
mod mapping;

use ndms_racks::{Payload, RackKind, RackState, grouping::DRUM_BASE, links::LinkOwner};
use serde::{Deserialize, Serialize};

use crate::{DeviceId, DeviceKind, SessionError, device, edit::Candidate, rack_edit};
pub use mapping::{RackMappingCurve, RackMappingTarget, RackMixParameter, rack_mapping_range};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RackEdit {
    SetMacro {
        index: usize,
        value: Option<f64>,
        name: Option<String>,
    },
    SetRackGain {
        volume: f64,
    },
    SetRackMode {
        mode: u8,
    },
    SetDryWet {
        value: f64,
    },
    SetSelector {
        selector: f64,
    },
    SetMidiOutput {
        merge: Option<bool>,
        thru: Option<bool>,
    },
    SetRackPdc {
        enabled: bool,
    },
    SetSelectorFollow {
        follow: bool,
    },
    SetKitTiming {
        swing: Option<f64>,
        humanize: Option<f64>,
    },
    SetInstrumentBehavior {
        mono: Option<bool>,
        glide: Option<f64>,
    },
    SetChainMix {
        chain: usize,
        volume: Option<f64>,
        pan: Option<f64>,
        mute: Option<bool>,
        solo: Option<bool>,
        transpose: Option<i16>,
    },
    SetChainName {
        chain: usize,
        name: String,
    },
    AddChain {
        instrument_kind: Option<i32>,
    },
    RemoveChain {
        chain: usize,
    },
    SetChainInstrument {
        chain: usize,
        instrument_kind: i32,
    },
    SetChainTrigger {
        chain: usize,
        note: u8,
    },
    SetChainPad {
        chain: usize,
        choke: Option<u8>,
        tune: Option<i16>,
        decay: Option<f64>,
    },
    SetChainZone {
        chain: usize,
        key: [Option<u8>; 2],
        velocity: [Option<u8>; 2],
        select: [Option<u8>; 2],
    },
    AddChild {
        chain: usize,
        kind: DeviceKind,
        builtin_kind: i32,
    },
    RemoveChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
    },
    SetChildBypass {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        bypassed: bool,
    },
    MoveChain {
        chain: usize,
        index: usize,
    },
    DuplicateChain {
        chain: usize,
        index: usize,
    },
    MoveChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    DuplicateChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    SetDeviceParameter {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
        value: f64,
    },
    SetMacroCurve {
        index: usize,
        curve: RackMappingCurve,
    },
    AddMapping {
        macro_index: usize,
        target: RackMappingTarget,
        min: f64,
        max: f64,
    },
    RemoveMapping {
        index: usize,
    },
    SetMapping {
        index: usize,
        min: Option<f64>,
        max: Option<f64>,
        curve: Option<RackMappingCurve>,
    },
}

pub(crate) fn apply(
    batch: &mut Candidate<'_>,
    id: DeviceId,
    outer_chain: Option<usize>,
    edit: &RackEdit,
) -> Result<(), SessionError> {
    let position = device::position(batch, id)?;
    let mut root = rack_edit::read_at(&batch.document, device::get(batch, position), position)?;
    let (rack, host) = if let Some(index) = outer_chain {
        let nested = (root.kind == RackKind::Instrument)
            .then(|| root.chains.get_mut(index))
            .flatten()
            .filter(|chain| chain.instrument.kind == 4)
            .map(|chain| &mut chain.instrument.payload);
        let Some(Payload::Rack(rack)) = nested else {
            return Err(SessionError::InvalidEdit("unknown nested drum rack"));
        };
        (rack.as_mut(), DRUM_BASE - index as i32)
    } else {
        (&mut root, rack_edit::host(position)?)
    };
    let owner = LinkOwner::Track(position.track);
    let changed = match edit {
        RackEdit::SetMacro { index, value, name } => {
            set_macro(rack, *index, *value, name.as_deref())?
        }
        RackEdit::SetRackGain { volume } => {
            require_audio_signal(rack)?;
            set(
                &mut rack.volume,
                bounded(*volume, 0.0, 4.0, "rack gain outside 0..4")?,
            )
        }
        RackEdit::SetRackMode { mode } => {
            if *mode > 2 || (rack.kind == RackKind::Midi && *mode == 1) {
                return Err(SessionError::InvalidEdit("unsupported rack mode"));
            }
            set(&mut rack.mode, i32::from(*mode))
        }
        RackEdit::SetDryWet { value } => {
            if rack.kind != RackKind::Audio && outer_chain.is_none() {
                return Err(SessionError::InvalidEdit(
                    "dry/wet requires an effect rack address",
                ));
            }
            set(&mut rack.dry_wet, unit(*value)?)
        }
        RackEdit::SetSelector { selector } => set(&mut rack.selector, unit(*selector)?),
        RackEdit::SetMidiOutput { merge, thru } => {
            if rack.kind != RackKind::Midi {
                return Err(SessionError::InvalidEdit(
                    "MIDI output requires a MIDI rack",
                ));
            }
            update(&mut rack.merge, *merge) | update(&mut rack.thru, *thru)
        }
        RackEdit::SetRackPdc { enabled } => {
            require_audio_signal(rack)?;
            set(&mut rack.pdc, *enabled)
        }
        RackEdit::SetSelectorFollow { follow } => {
            if rack.kind != RackKind::Audio {
                return Err(SessionError::InvalidEdit(
                    "selector follow requires an audio effect rack",
                ));
            }
            set(&mut rack.selector_follow, *follow)
        }
        RackEdit::SetKitTiming { swing, humanize } => {
            if rack.kind != RackKind::Drum {
                return Err(SessionError::InvalidEdit("kit timing requires a drum rack"));
            }
            update(&mut rack.swing, swing.map(unit).transpose()?)
                | update(&mut rack.humanize, humanize.map(unit).transpose()?)
        }
        RackEdit::SetInstrumentBehavior { mono, glide } => {
            if rack.kind != RackKind::Instrument {
                return Err(SessionError::InvalidEdit(
                    "mono and glide require an instrument rack",
                ));
            }
            update(&mut rack.mono, *mono) | update(&mut rack.glide, glide.map(unit).transpose()?)
        }
        RackEdit::SetChainMix { .. }
        | RackEdit::SetChainName { .. }
        | RackEdit::AddChain { .. }
        | RackEdit::RemoveChain { .. }
        | RackEdit::SetChainInstrument { .. }
        | RackEdit::SetChainTrigger { .. }
        | RackEdit::SetChainPad { .. }
        | RackEdit::SetChainZone { .. }
        | RackEdit::AddChild { .. }
        | RackEdit::RemoveChild { .. }
        | RackEdit::SetChildBypass { .. } => {
            chain::apply(rack, &mut batch.manifest, owner, host, edit)?
        }
        RackEdit::MoveChain { .. }
        | RackEdit::DuplicateChain { .. }
        | RackEdit::MoveChild { .. }
        | RackEdit::DuplicateChild { .. }
        | RackEdit::SetDeviceParameter { .. } => {
            rack_edit::apply_operation(rack, &mut batch.manifest, owner, host, edit)?
        }
        RackEdit::SetMacroCurve { .. }
        | RackEdit::AddMapping { .. }
        | RackEdit::RemoveMapping { .. }
        | RackEdit::SetMapping { .. } => mapping::apply(rack, edit)?,
    };
    if changed {
        rack_edit::stage(batch, position, &root)?;
    }
    Ok(())
}

fn set_macro(
    rack: &mut RackState,
    index: usize,
    value: Option<f64>,
    name: Option<&str>,
) -> Result<bool, SessionError> {
    if index >= rack.macro_values.len() {
        return Err(SessionError::InvalidEdit("rack macro index outside 0..8"));
    }
    let value = value.map(unit).transpose()?;
    let mut changed = false;
    if let Some(name) = name {
        validate_name(name)?;
        changed = set(&mut rack.macro_names[index], name.to_owned());
    }
    if let Some(value) = value {
        changed |= rack.apply_macro_with_changes(index, value)?;
    }
    Ok(changed)
}

fn set<T: PartialEq>(field: &mut T, value: T) -> bool {
    if *field == value {
        return false;
    }
    *field = value;
    true
}

fn update<T: PartialEq>(field: &mut T, value: Option<T>) -> bool {
    value.is_some_and(|value| set(field, value))
}

fn unit(value: f64) -> Result<f32, SessionError> {
    bounded(value, 0.0, 1.0, "rack control outside 0..1")
}

fn bounded(
    value: f64,
    minimum: f64,
    maximum: f64,
    reason: &'static str,
) -> Result<f32, SessionError> {
    crate::edit::validate_number(value, minimum, maximum, reason)?;
    Ok(value as f32)
}

fn validate_name(name: &str) -> Result<(), SessionError> {
    if name.len() > 64 * 1024 || name.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "rack name is too large or contains NUL",
        ));
    }
    Ok(())
}

fn require_audio_signal(rack: &RackState) -> Result<(), SessionError> {
    if rack.kind == RackKind::Midi {
        return Err(SessionError::InvalidEdit(
            "rack control requires audio output",
        ));
    }
    Ok(())
}
