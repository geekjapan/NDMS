// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{
    Child, Payload, RackKind, RackState,
    links::{self, LinkOwner},
};
use serde_json::{Value, json};

use crate::device;
use crate::edit::{Candidate, object, validate_number};
use crate::identity::{DevicePosition, Identities};
use crate::{Command, DeviceId, DeviceKind, RackEdit, SessionError, TrackId, rack_transactions};

pub(crate) fn read(
    document: &ProjectDocument,
    ids: &Identities,
    rack: DeviceId,
) -> Result<RackState, SessionError> {
    let position = ids
        .device_position(rack)
        .ok_or(SessionError::UnknownDevice(rack))?;
    read_at(
        document,
        device::node(document.manifest(), position),
        position,
    )
}

pub(super) fn read_at(
    document: &ProjectDocument,
    node: &Value,
    position: DevicePosition,
) -> Result<RackState, SessionError> {
    let kind = match (
        position.kind,
        node["kind"].as_i64(),
        node["builtinKind"].as_i64(),
    ) {
        (DeviceKind::Audio, _, Some(5)) => RackKind::Audio,
        (DeviceKind::Midi, Some(6), _) => RackKind::Midi,
        (DeviceKind::Instrument, Some(3), _) => RackKind::Instrument,
        (DeviceKind::Instrument, Some(4), _) => RackKind::Drum,
        _ => return Err(SessionError::InvalidEdit("device is not a supported rack")),
    };
    let state = node
        .get("state")
        .filter(|state| !state.is_null())
        .map(|state| {
            state
                .as_str()
                .ok_or(SessionError::MalformedField("rack state"))
        })
        .transpose()?;
    Ok(ndms_racks::read_state(document, kind, state)?)
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    let (rack_id, operation) = match *command {
        MoveRackChain { rack, chain, index } => (rack, RackEdit::MoveChain { chain, index }),
        DuplicateRackChain { rack, chain, index } => {
            (rack, RackEdit::DuplicateChain { chain, index })
        }
        MoveRackChild {
            rack,
            chain,
            kind,
            slot,
            index,
        } => (
            rack,
            RackEdit::MoveChild {
                chain,
                kind,
                slot,
                index,
            },
        ),
        DuplicateRackChild {
            rack,
            chain,
            kind,
            slot,
            index,
        } => (
            rack,
            RackEdit::DuplicateChild {
                chain,
                kind,
                slot,
                index,
            },
        ),
        SetRackDeviceParameter {
            rack,
            chain,
            kind,
            slot,
            index,
            value,
        } => (
            rack,
            RackEdit::SetDeviceParameter {
                chain,
                kind,
                slot,
                index,
                value,
            },
        ),
        _ => unreachable!(),
    };
    rack_transactions::apply(edit, rack_id, None, &operation)
}

pub(crate) fn apply_track_rack(
    edit: &mut Candidate<'_>,
    track: TrackId,
    operation: &RackEdit,
) -> Result<(), SessionError> {
    let index = edit.track_index(track)?;
    let row = &edit.manifest["tracks"][index];
    let instrument = &row["instrument"];
    let plugin = &instrument["pluginId"];
    if row["type"] != 1
        || !matches!(instrument["kind"].as_i64(), Some(3 | 4))
        || (!plugin.is_null() && plugin != "")
    {
        return Err(SessionError::InvalidEdit("expected a built-in track rack"));
    }
    let rack = edit.ids.0[index]
        .devices(DeviceKind::Instrument)
        .first()
        .copied()
        .ok_or(SessionError::InvalidEdit(
            "track rack device is unavailable",
        ))?;
    rack_transactions::apply(edit, rack, None, operation)
}

pub(super) fn apply_operation(
    state: &mut RackState,
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    operation: &RackEdit,
) -> Result<bool, SessionError> {
    match operation {
        RackEdit::MoveChain { chain, index } => {
            let mapping = state.move_chain(*chain, *index)?;
            if chain == index {
                return Ok(false);
            }
            links::remap_chains(manifest, owner, host, &mapping)?;
        }
        RackEdit::DuplicateChain { chain, index } => {
            let count = state.chains.len();
            let at = state.duplicate_chain(*chain)?;
            links::duplicate_chain(manifest, owner, host, *chain, count)?;
            if at != *index {
                let mapping = state.move_chain(at, *index)?;
                links::remap_chains(manifest, owner, host, &mapping)?;
            }
        }
        RackEdit::MoveChild {
            chain,
            kind,
            slot,
            index,
        } => {
            let midi = is_midi_insert(*kind)?;
            let mapping = state.move_child(*chain, midi, *slot, *index)?;
            if slot == index {
                return Ok(false);
            }
            links::remap_children(manifest, owner, host, *chain, midi, &mapping)?;
        }
        RackEdit::DuplicateChild {
            chain,
            kind,
            slot,
            index,
        } => {
            let midi = is_midi_insert(*kind)?;
            let chain_data = state
                .chains
                .get(*chain)
                .ok_or(SessionError::InvalidEdit("unknown rack chain"))?;
            let count = if midi {
                chain_data.midi.len()
            } else {
                chain_data.effects.len()
            };
            state.duplicate_child(*chain, midi, *slot, *index)?;
            links::duplicate_child(manifest, owner, host, *chain, midi, *slot, *index, count)?;
        }
        RackEdit::SetDeviceParameter {
            chain,
            kind,
            slot,
            index,
            value,
        } => {
            let chain = state
                .chains
                .get_mut(*chain)
                .ok_or(SessionError::InvalidEdit("unknown rack chain"))?;
            let child = match kind {
                DeviceKind::Audio => chain.effects.get_mut(*slot),
                DeviceKind::Midi => chain.midi.get_mut(*slot),
                DeviceKind::Instrument if *slot == 0 => Some(&mut chain.instrument),
                DeviceKind::Instrument => None,
            }
            .ok_or(SessionError::InvalidEdit("unknown rack child"))?;
            if !set_parameter(child, *kind, *index, *value)? {
                return Ok(false);
            }
        }
        _ => unreachable!(),
    }

    Ok(true)
}

pub(super) fn host(position: DevicePosition) -> Result<i32, SessionError> {
    match position.kind {
        DeviceKind::Audio => i32::try_from(position.index).ok(),
        DeviceKind::Instrument => Some(-1),
        DeviceKind::Midi => i32::try_from(position.index)
            .ok()
            .and_then(|index| (-1000_i32).checked_sub(index)),
    }
    .ok_or(SessionError::InvalidEdit(
        "rack host index exceeds storage range",
    ))
}

pub(super) fn stage(
    edit: &mut Candidate<'_>,
    position: DevicePosition,
    state: &RackState,
) -> Result<(), SessionError> {
    let encoded = state.encode()?;
    let (document, reference) = edit.document.with_plugin_state(&encoded)?;
    edit.document = Cow::Owned(document);
    object(device::get_mut(edit, position)?, "rack")?.insert("state".into(), json!(reference));
    Ok(())
}

fn is_midi_insert(kind: DeviceKind) -> Result<bool, SessionError> {
    match kind {
        DeviceKind::Audio => Ok(false),
        DeviceKind::Midi => Ok(true),
        DeviceKind::Instrument => Err(SessionError::InvalidEdit(
            "rack instrument has a single fixed slot",
        )),
    }
}

fn set_parameter(
    child: &mut Child,
    kind: DeviceKind,
    index: usize,
    value: f64,
) -> Result<bool, SessionError> {
    if !child.plugin_id.is_empty() || child.payload.rack().is_some() {
        return Err(SessionError::InvalidEdit(
            "rack child parameter needs a built-in device",
        ));
    }
    let dto = json!({"kind":child.kind,"builtinKind":child.kind});
    let (min, max) = device::parameter_range(&dto, kind, index)?;
    validate_number(value, min, max, "rack child parameter is outside its range")?;
    let value = value as f32;
    match kind {
        DeviceKind::Instrument => {
            let original = child.payload.bytes().filter(|bytes| !bytes.is_empty());
            let values = ndms_instruments::parameter_values(child.kind, original)?;
            if values[index] == value {
                return Ok(false);
            }
            child.payload = Payload::Bytes(ndms_instruments::with_parameter_value(
                child.kind, original, index, value,
            )?);
        }
        DeviceKind::Midi => {
            let effect = MidiEffectKind::ALL
                .get(child.kind as usize)
                .ok_or(SessionError::InvalidEdit("unsupported rack MIDI effect"))?;
            let mut params = child.params.clone();
            // Native racks fill missing slots from the constructor without legacy top-level conversions.
            params.extend((params.len()..effect.param_count()).map(|index| {
                effect
                    .param(index)
                    .expect("registered MIDI parameter")
                    .default
            }));
            let mut values =
                ndms_midi_effects::parameter_values(&json!({"kind":child.kind,"params":params}))?;
            if values[index] == value {
                return Ok(false);
            }
            values[index] = value;
            child.params = values;
        }
        DeviceKind::Audio => {
            let metadata = ndms_effects::builtin_parameters(child.kind as u32)
                .ok_or(SessionError::InvalidEdit("unsupported rack audio effect"))?;
            let default = |index: usize| {
                if child.kind == 16 && index == 10 && child.params.len() <= 10 {
                    0.
                } else {
                    metadata[index].default
                }
            };
            if child
                .params
                .get(index)
                .copied()
                .unwrap_or_else(|| default(index))
                == value
            {
                return Ok(false);
            }
            let append = (child.params.len()..=index)
                .map(default)
                .collect::<Vec<_>>();
            child.params.extend(append);
            child.params[index] = value;
        }
    }
    Ok(true)
}
