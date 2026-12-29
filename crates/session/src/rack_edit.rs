// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) mod hosted;

use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{
    Child, Payload, RackKind, RackState,
    links::{self, LinkOwner},
};
use serde_json::{Value, json};

use crate::device::{self, Location};
use crate::edit::{Candidate, object, validate_number};
use crate::identity::{DevicePosition, Identities};
use crate::{Command, DeviceId, DeviceKind, RackEdit, SessionError, TrackId, rack_transactions};

pub(crate) fn read(
    document: &ProjectDocument,
    ids: &Identities,
    rack: DeviceId,
    budget: &mut ndms_racks::RackReadBudget,
) -> Result<RackState, SessionError> {
    let position = Location::resolve(ids, rack)?;
    read_bounded(
        document,
        position.node(document.manifest()),
        position,
        budget,
    )
}

pub(super) fn read_at(
    document: &ProjectDocument,
    node: &Value,
    position: impl Into<Location>,
) -> Result<RackState, SessionError> {
    read_bounded(document, node, position.into(), &mut Default::default())
}

pub(crate) fn read_bounded(
    document: &ProjectDocument,
    node: &Value,
    position: Location,
    budget: &mut ndms_racks::RackReadBudget,
) -> Result<RackState, SessionError> {
    let kind = match (
        position.kind(),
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
    Ok(budget.read(document, kind, state)?)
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

pub(crate) fn apply_insert_rack(
    edit: &mut Candidate<'_>,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
    expected: Option<DeviceId>,
    operation: &RackEdit,
) -> Result<(), SessionError> {
    let track = edit.track_index(track)?;
    let position = DevicePosition { track, kind, index };
    let node = device::get(edit, position);
    let supported = match kind {
        DeviceKind::Audio => node["builtinKind"] == 5,
        DeviceKind::Midi => edit.manifest["tracks"][track]["type"] == 1 && node["kind"] == 6,
        DeviceKind::Instrument => false,
    };
    if !supported || !node["pluginId"].is_null() {
        return Err(SessionError::InvalidEdit("expected a built-in insert rack"));
    }
    let rack = edit.ids.0[track]
        .devices(kind)
        .get(index)
        .copied()
        .ok_or(SessionError::InvalidEdit("unknown insert rack index"))?;
    let matches = match expected {
        Some(expected) => rack == expected,
        None => edit.original_ids.device_position(rack).is_none(),
    };
    if !matches {
        return Err(SessionError::InvalidEdit("stale insert rack index"));
    }
    rack_transactions::apply(edit, rack, None, operation)
}

pub(super) fn apply_operation(
    state: &mut RackState,
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    operation: &RackEdit,
    chain_remap: &mut Option<Vec<Option<usize>>>,
) -> Result<bool, SessionError> {
    match operation {
        RackEdit::MoveChain { chain, index } => {
            let mapping = state.move_chain(*chain, *index)?;
            if chain == index {
                return Ok(false);
            }
            links::remap_chains(manifest, owner, host, &mapping)?;
            *chain_remap = Some(mapping);
        }
        RackEdit::DuplicateChain { chain, index } => {
            let count = state.chains.len();
            let at = state.duplicate_chain(*chain)?;
            links::duplicate_chain(manifest, owner, host, *chain, count)?;
            let inserted = (0..count).map(|old| old + usize::from(old >= at));
            *chain_remap = Some(if at == *index {
                inserted.map(Some).collect()
            } else {
                let mapping = state.move_chain(at, *index)?;
                links::remap_chains(manifest, owner, host, &mapping)?;
                inserted.map(|index| mapping[index]).collect()
            });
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
        RackEdit::MoveChildToChain {
            chain,
            kind,
            slot,
            destination,
        } => {
            let midi = is_midi_insert(*kind)?;
            let (count, at) = state.move_child_to_chain(*chain, midi, *slot, *destination)?;
            links::transfer_child(
                manifest,
                owner,
                host,
                *chain,
                midi,
                *slot,
                count,
                (*destination, at),
            )?;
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
            chain, kind, slot, ..
        }
        | RackEdit::SetDeviceParameters {
            chain, kind, slot, ..
        } => {
            let child = child_at(state, *chain, *kind, *slot)?;
            let encoded_slot = match kind {
                DeviceKind::Audio => *slot as i32,
                DeviceKind::Instrument => -1,
                DeviceKind::Midi => -1000 - *slot as i32,
            };
            let target = links::CvTarget::Child {
                host,
                chain: *chain,
                slot: encoded_slot,
            };
            let mut apply = |index, value| {
                let changed = set_parameter(child, *kind, index, value)?;
                if changed {
                    target.set_base(manifest, owner, index, value as f32);
                }
                Ok::<_, SessionError>(changed)
            };
            let (changed, trigger) = match operation {
                RackEdit::SetDeviceParameter { index, value, .. } => {
                    (apply(*index, *value)?, matches!(*index, 16 | 24))
                }
                RackEdit::SetDeviceParameters { values, .. } => {
                    let mut seen = [false; 4096];
                    let mut changed = false;
                    for &(index, value) in values {
                        if seen
                            .get_mut(index)
                            .is_none_or(|seen| std::mem::replace(seen, true))
                        {
                            return Err(SessionError::InvalidEdit(
                                "invalid rack child parameter batch",
                            ));
                        }
                        changed |= apply(index, f64::from(value))?;
                    }
                    (changed, seen[16] || seen[24])
                }
                _ => unreachable!(),
            };
            if changed
                && trigger
                && *kind == DeviceKind::Audio
                && child.kind == 19
                && !DeviceKind::builtin_sidechain_part(child.kind, |index| {
                    child.params.get(index).copied()
                })
                && links::nested_sidechains(device::bus_mut(manifest, owner))?
                    .iter()
                    .any(|route| {
                        route.host == host
                            && route.chain == *chain
                            && usize::try_from(route.slot) == Ok(*slot)
                            && route.part.is_some()
                    })
            {
                return Err(SessionError::InvalidEdit(
                    "MIDI sidechain keys require a whole track",
                ));
            }
            return Ok(changed);
        }
        _ => unreachable!(),
    }

    Ok(true)
}

pub(super) fn host(position: impl Into<Location>) -> Result<i32, SessionError> {
    let position = position.into();
    match position.kind() {
        DeviceKind::Audio => i32::try_from(position.index()).ok(),
        DeviceKind::Instrument => Some(-1),
        DeviceKind::Midi => i32::try_from(position.index())
            .ok()
            .and_then(|index| (-1000_i32).checked_sub(index)),
    }
    .ok_or(SessionError::InvalidEdit(
        "rack host index exceeds storage range",
    ))
}

pub(super) fn stage(
    edit: &mut Candidate<'_>,
    position: impl Into<Location>,
    state: &RackState,
) -> Result<(), SessionError> {
    let reference = edit.stage_rack_state(state)?;
    object(position.into().get_mut(edit)?, "rack")?.insert("state".into(), json!(reference));
    Ok(())
}

pub(super) fn stage_with_hosted(
    edit: &mut Candidate<'_>,
    position: impl Into<Location>,
    rack: DeviceId,
    state: &RackState,
    change: Option<(Option<usize>, &RackEdit)>,
) -> Result<(), SessionError> {
    let position = position.into();
    let previous = position.node(&edit.manifest)["state"]
        .as_str()
        .map(str::to_owned);
    stage(edit, position, state)?;
    if let Some((None, operation)) = change {
        crate::rack_grouping::cards::remap(position.get_mut(edit)?, operation);
    }
    hosted::update(edit, rack, position, previous.as_deref(), state, change);
    Ok(())
}

/// An effect inside a rack chain, or inside a Drum Rack nested in an outer chain.
#[derive(Clone, Copy)]
pub(crate) struct EffectSlot {
    pub outer_chain: Option<usize>,
    pub chain: usize,
    pub slot: usize,
}

impl EffectSlot {
    /// Finds a built-in effect whose state is plain bytes.
    pub(crate) fn find(self, rack: &mut RackState, builtin: i32) -> Option<&mut Child> {
        let rack = match self.outer_chain {
            Some(outer) => rack_transactions::nested_drum(rack, outer).ok()?,
            None => rack,
        };
        rack.chains
            .get_mut(self.chain)?
            .effects
            .get_mut(self.slot)
            .filter(|fx| {
                fx.kind == builtin && fx.plugin_id.is_empty() && fx.payload.bytes().is_some()
            })
    }
}

/// Changes one effect and leaves the rest of the stored rack byte for byte.
pub(crate) fn edit_effect(
    edit: &mut Candidate<'_>,
    rack: DeviceId,
    change: impl FnOnce(&mut RackState) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let position = Location::resolve(&edit.ids, rack)?;
    let row = position.node(&edit.manifest);
    let mut state = read_at(&edit.document, row, position)?;
    if state.kind == RackKind::Midi
        || row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
        || device::read_native_state_from(&edit.document, row)?
            .is_some_and(|bytes| state.encode().ok().as_ref() != Some(&bytes))
    {
        return Err(SessionError::InvalidEdit(
            "existing rack state cannot be safely rewritten",
        ));
    }
    let previous = row["state"].as_str().map(str::to_owned);
    change(&mut state)?;
    edit.state_prune_candidates.extend(previous);
    stage_with_hosted(edit, position, rack, &state, None)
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

fn child_at(
    state: &mut RackState,
    chain: usize,
    kind: DeviceKind,
    slot: usize,
) -> Result<&mut Child, SessionError> {
    let chain = state
        .chains
        .get_mut(chain)
        .ok_or(SessionError::InvalidEdit("unknown rack chain"))?;
    match kind {
        DeviceKind::Audio => chain.effects.get_mut(slot),
        DeviceKind::Midi => chain.midi.get_mut(slot),
        DeviceKind::Instrument if slot == 0 => Some(&mut chain.instrument),
        DeviceKind::Instrument => None,
    }
    .ok_or(SessionError::InvalidEdit("unknown rack child"))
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

pub fn parse_rack_midi_note(note: &str) -> Option<u8> {
    let text = note.trim().to_ascii_uppercase();
    if let Ok(number) = text.parse::<u8>() {
        return (number <= 127).then_some(number);
    }
    let (letter, rest) = text.split_at_checked(1)?;
    let base = match letter {
        "C" => 0_i16,
        "D" => 2,
        "E" => 4,
        "F" => 5,
        "G" => 7,
        "A" => 9,
        "B" => 11,
        _ => return None,
    };
    let (accidental, octave) = if let Some(octave) = rest.strip_prefix('#') {
        (1, octave)
    } else if let Some(octave) = rest.strip_prefix('B') {
        (-1, octave)
    } else {
        (0, rest)
    };
    let octave = octave.parse::<i16>().ok()?.checked_add(1)?;
    let number = octave.checked_mul(12)?.checked_add(base + accidental)?;
    u8::try_from(number).ok().filter(|number| *number <= 127)
}
