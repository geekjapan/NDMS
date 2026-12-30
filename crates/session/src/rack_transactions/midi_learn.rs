// SPDX-License-Identifier: AGPL-3.0-only
// Rack MIDI target addresses follow Nota MidiLearn.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::cmp::Ordering;

use ndms_project::ProjectDocument;
use ndms_racks::RackState;
use serde_json::{Value, json};

use crate::{
    DeviceId, DeviceKind, LaunchMapping, ProjectSession, RackEdit, SessionError, TrackId,
    edit::Candidate, identity::DevicePosition, song_midi::RackScope,
};

const MUTE: u64 = 13;
const SOLO: u64 = 14;

impl ProjectSession {
    pub fn rack_midi_mappings(
        &self,
    ) -> impl Iterator<Item = (TrackId, DeviceId, usize, bool, LaunchMapping)> + '_ {
        self.document().midi_map_rows().iter().filter_map(|row| {
            if !crate::launch_mapping::global(row) {
                return None;
            }
            let (index, host, chain, solo) = address(row)?;
            let track = self.track_id(index)?;
            let (stage, slot) = rack_slot(host.into())?;
            let rack = self.device_id(track, stage, slot)?;
            Some((track, rack, chain, solo, LaunchMapping::read(row)?))
        })
    }
}

/// The device chain and slot behind a rack address (MidiLearn.cs 80-82).
pub(crate) fn rack_slot(host: i64) -> Option<(DeviceKind, usize)> {
    Some(match host {
        -1 => (DeviceKind::Instrument, 0),
        0.. => (DeviceKind::Audio, usize::try_from(host).ok()?),
        -99_999..=-1000 => (DeviceKind::Midi, usize::try_from(-1000 - host).ok()?),
        _ => return None,
    })
}

fn address(row: &Value) -> Option<(usize, i32, usize, bool)> {
    let solo = match row["Kind"].as_u64()? {
        MUTE => false,
        SOLO => true,
        _ => return None,
    };
    Some((
        crate::launch_mapping::row_index(row, "TrackIndex")?,
        i32::try_from(row["DeviceIndex"].as_i64()?).ok()?,
        crate::launch_mapping::row_index(row, "ParamIndex")?,
        solo,
    ))
}

pub(super) fn edit(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
    chain: usize,
    solo: bool,
    mapping: Option<LaunchMapping>,
) -> Result<(), SessionError> {
    if mapping.is_some_and(|mapping| !mapping.valid()) {
        return Err(SessionError::InvalidEdit("invalid rack MIDI mapping"));
    }
    let rows = crate::launch_mapping::editable(document)?;
    let matches_target = |row: &Value| {
        crate::launch_mapping::global(row) && address(row) == Some((track, host, chain, solo))
    };
    let Some(mapping) = mapping else {
        rows.retain(|row| !matches_target(row));
        return Ok(());
    };
    let (source, channel, number) = mapping.wire_source();
    let updated = json!({
        "Kind": if solo { SOLO } else { MUTE },
        "TrackIndex": track,
        "DeviceIndex": host,
        "ParamIndex": chain,
        "SourceKind": source,
        "Channel": channel,
        "Number": number,
        "RangeMin": mapping.min,
        "RangeMax": mapping.max,
        "Invert": mapping.invert,
    });
    rows.retain(|row| !matches_target(row));
    rows.push(updated);
    Ok(())
}

/// Keeps the rows of an edited rack on the controls that they were learned for.
/// Nota leaves the indices alone, so its rows drift to whatever took the slot.
pub(super) fn follow(
    batch: &mut Candidate<'_>,
    scope: &RackScope,
    rack: &RackState,
    edit: &RackEdit,
    chains: Option<&[Option<usize>]>,
) -> Result<(), SessionError> {
    let moves_children = matches!(
        edit,
        RackEdit::RemoveChild { .. }
            | RackEdit::MoveChild { .. }
            | RackEdit::MoveChildToChain { .. }
            | RackEdit::DuplicateChild { .. }
            | RackEdit::SetChainInstrument { .. }
    );
    if (chains.is_none() && !moves_children) || !batch.has_controller_rows() {
        return Ok(());
    }
    batch.sync_track_sidecars()?;
    let document = batch.document.to_mut();
    if let Some(map) = chains {
        remap_chains(document, scope, map)?;
    }
    // Only a MIDI Effect Rack addresses its MIDI effects.
    let addressed = |kind| match kind {
        DeviceKind::Audio => scope.host > -1000,
        DeviceKind::Midi => scope.host <= -1000,
        DeviceKind::Instrument => false,
    };
    match *edit {
        RackEdit::RemoveChild { chain, kind, slot } if addressed(kind) => {
            scope.remap_effects(document, |at, old| {
                if at != chain || old < slot {
                    Some((at, old))
                } else {
                    (old > slot).then(|| (at, old - 1))
                }
            })
        }
        RackEdit::MoveChild {
            chain,
            kind,
            slot,
            index,
        } if addressed(kind) => scope.remap_effects(document, |at, old| {
            let new = if at != chain {
                old
            } else if old == slot {
                index
            } else if slot < old && old <= index {
                old - 1
            } else if index <= old && old < slot {
                old + 1
            } else {
                old
            };
            Some((at, new))
        }),
        RackEdit::MoveChildToChain {
            chain,
            kind,
            slot,
            destination,
        } if addressed(kind) => {
            let count = rack.chains.get(destination).map_or(0, |row| match kind {
                DeviceKind::Midi => row.midi.len(),
                _ => row.effects.len(),
            });
            scope.remap_effects(document, |at, old| {
                Some(match (at == chain, old.cmp(&slot)) {
                    (true, Ordering::Equal) => (destination, count.saturating_sub(1)),
                    (true, Ordering::Greater) => (at, old - 1),
                    _ => (at, old),
                })
            })
        }
        RackEdit::DuplicateChild {
            chain, kind, index, ..
        } if addressed(kind) => scope.remap_effects(document, |at, old| {
            Some((at, old + usize::from(at == chain && old >= index)))
        }),
        RackEdit::SetChainInstrument { chain, .. } => scope.clear_instrument(document, chain),
        _ => Ok(()),
    }
}

pub(crate) fn remap_chains(
    document: &mut ProjectDocument,
    scope: &RackScope,
    old_to_new: &[Option<usize>],
) -> Result<(), SessionError> {
    scope.remap_chains(document, old_to_new)?;
    if scope.outer.is_some() {
        return Ok(());
    }
    let (track, host) = (scope.track, scope.host);
    crate::controller_overrides::remap_chains(document, track, host, old_to_new)?;
    remap(document, |row, (owner, rack, chain, _)| {
        if (owner, rack) != (track, host) {
            return true;
        }
        if let Some(Some(new)) = old_to_new.get(chain) {
            row["ParamIndex"] = json!(new);
            true
        } else {
            false
        }
    })
}

pub(crate) fn remap_devices(
    document: &mut ProjectDocument,
    track: usize,
    kind: DeviceKind,
    old_to_new: &[Option<usize>],
) -> Result<(), SessionError> {
    crate::controller_overrides::remap_devices(document, track, kind, old_to_new)?;
    crate::song_midi::remap_devices(document, track, kind, old_to_new)?;
    remap(document, |row, (owner, host, _, _)| {
        if owner != track {
            return true;
        }
        let Some((_, slot)) = rack_slot(host.into()).filter(|(stage, _)| *stage == kind) else {
            return true;
        };
        if let Some(Some(new)) = old_to_new.get(slot) {
            row["DeviceIndex"] = json!(match kind {
                DeviceKind::Instrument => -1,
                DeviceKind::Audio => *new as i64,
                DeviceKind::Midi => -1000 - *new as i64,
            });
            true
        } else {
            false
        }
    })
}

fn remap(
    document: &mut ProjectDocument,
    mut update: impl FnMut(&mut Value, (usize, i32, usize, bool)) -> bool,
) -> Result<(), SessionError> {
    if document
        .midi_map_rows()
        .iter()
        .any(|row| address(row).is_some())
    {
        crate::launch_mapping::editable(document)?
            .retain_mut(|row| address(row).is_none_or(|addr| update(row, addr)));
    }
    Ok(())
}

/// The controller rows of a device that is moving to another chain.
#[derive(Default)]
pub(crate) struct DeviceRows {
    learned: Vec<Value>,
    overrides: crate::controller_overrides::Moved,
}

impl DeviceRows {
    pub(crate) fn has_learned(&self) -> bool {
        !self.learned.is_empty()
    }
}

pub(crate) fn take_device_rows(
    edit: &mut Candidate<'_>,
    source: DevicePosition,
) -> Result<DeviceRows, SessionError> {
    let host = crate::rack_edit::host(source)?;
    let matches = |row: &Value| {
        address(row).is_some_and(|(track, rack, _, _)| (track, rack) == (source.track, host))
            || crate::song_midi::device_position(row).is_some_and(|pos| {
                pos.track == source.track && pos.kind == source.kind && pos.index == source.index
            })
    };
    if !edit.has_controller_rows() {
        return Ok(DeviceRows::default());
    }
    edit.sync_track_sidecars()?;
    let mut rows = DeviceRows::default();
    if edit.document.controller_overrides().is_some() {
        rows.overrides =
            crate::controller_overrides::take_device(edit.document.to_mut(), source.track, host)?;
    }
    if edit.document.midi_map_rows().iter().any(matches) {
        rows.learned = crate::launch_mapping::editable(edit.document.to_mut())?
            .extract_if(.., |row| matches(row))
            .collect();
    }
    Ok(rows)
}

pub(crate) fn append_device_rows(
    edit: &mut Candidate<'_>,
    dest: DevicePosition,
    mut moved: DeviceRows,
) -> Result<(), SessionError> {
    let host = crate::rack_edit::host(dest)?;
    if !moved.overrides.is_empty() {
        crate::controller_overrides::append_device(
            edit.document.to_mut(),
            dest.track,
            host,
            moved.overrides,
        )?;
    }
    if !moved.learned.is_empty() {
        for row in &mut moved.learned {
            row["TrackIndex"] = json!(dest.track);
            if !crate::song_midi::move_slot(row, dest) {
                row["DeviceIndex"] = json!(host);
            }
        }
        crate::launch_mapping::editable(edit.document.to_mut())?.append(&mut moved.learned);
    }
    Ok(())
}
