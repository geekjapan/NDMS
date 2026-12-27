// SPDX-License-Identifier: AGPL-3.0-only
// Transfer contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use ndms_session::{Command, DeviceId, DeviceKind, TrackId};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    ScriptError,
    arrangement::Arrangement,
    project_view::{Device, ProjectView, Track},
    track_order::{TrackOrder, resolve_track},
    wire::{Edit, MAX_REQUEST},
};

pub(crate) struct DeviceMove {
    device: DeviceId,
    target: u32,
    index: usize,
    copy: bool,
}

impl DeviceMove {
    pub(crate) fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        Ok(Command::MoveDeviceToTrack {
            device: self.device,
            track: resolve_track(ids, self.target)?,
            index: self.index,
            copy: self.copy,
        })
    }
}

impl Edit {
    pub(crate) fn stage_device_move(
        &self,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
    ) -> Result<Option<(DeviceMove, Value)>, &'static str> {
        let Self::MoveDeviceToTrack {
            track_id,
            chain,
            index,
            target_track_id,
            at_index,
            copy,
        } = *self
        else {
            return Ok(None);
        };
        if track_id == 0 || target_track_id == 0 || track_id == target_track_id {
            return Err("device transfer requires two different non-master tracks");
        }
        if chain == DeviceKind::Instrument {
            return stage_instrument_move(project, arrangement, track_id, target_track_id, copy)
                .map(Some);
        }
        let index = usize::try_from(index).map_err(|_| "unknown source device index")?;
        if copy {
            project.check_extra_device()?;
        }
        let pos = |id| project.tracks.iter().position(|track| track.id == id);
        let source = pos(track_id).ok_or("unknown trackId")?;
        let target = pos(target_track_id).ok_or("unknown targetTrackId")?;
        let [source, target] = project
            .tracks
            .get_disjoint_mut([source, target])
            .map_err(|_| "device transfer requires two different tracks")?;
        let source = devices(source, chain)?;
        let target = devices(target, chain)?;
        let selected = source.get(index).ok_or("unknown source device index")?;
        if selected.hosted
            || !chain.supports_builtin_effect(selected.kind)
            || matches!(
                (chain, selected.kind),
                (DeviceKind::Audio, 5 | 28) | (DeviceKind::Midi, 6 | 7)
            )
        {
            return Err("device transfer requires a supported built-in effect");
        }
        let device = selected
            .id
            .ok_or("source device has no identity in the script snapshot")?;
        let insert = at_index
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&index| index <= target.len())
            .unwrap_or(target.len());
        project
            .automation
            .transfer(chain, (track_id, index), (target_track_id, insert), copy)?;
        let moved = if copy {
            Device {
                id: None,
                kind: selected.kind,
                hosted: false,
                name: selected.name.clone(),
                bypassed: selected.bypassed,
                parameters: selected.parameters.clone(),
                preset_tag: selected.preset_tag.clone(),
                rack: None,
            }
        } else {
            source.remove(index)
        };
        target.insert(insert, moved);
        let cleared = project.sidechains.transfer(
            &project.tracks,
            chain,
            (track_id, index),
            (target_track_id, insert),
            copy,
        )?;
        Ok(Some((
            DeviceMove {
                device,
                target: target_track_id,
                index: insert,
                copy,
            },
            json!({
                "index": insert, "sidechainCleared": cleared,
                "linksDropped": false, "sourceTrackRemoved": false
            }),
        )))
    }
}

fn devices(track: &mut Track, chain: DeviceKind) -> Result<&mut Vec<Device>, &'static str> {
    let devices = match chain {
        DeviceKind::Audio => &mut track.audio_devices,
        DeviceKind::Midi if track.kind == "instrument" => &mut track.midi_effects,
        _ => return Err("MIDI effects require instrument tracks"),
    };
    devices
        .0
        .as_mut()
        .ok_or("device list exceeds the script snapshot limit")
}

#[inline(never)]
fn stage_instrument_move(
    project: &mut ProjectView,
    arrangement: &mut Arrangement,
    source: u32,
    target: u32,
    copy: bool,
) -> Result<(DeviceMove, Value), &'static str> {
    let position = |id| project.tracks.iter().position(|track| track.id == id);
    let from = position(source).ok_or("unknown trackId")?;
    let to = position(target).ok_or("unknown targetTrackId")?;
    let [from, to] = project
        .tracks
        .get_disjoint_mut([from, to])
        .map_err(|_| "instrument transfer requires two different tracks")?;
    if from.kind != "instrument"
        || to.kind != "instrument"
        || !from.editable_instrument
        || (!to.editable_instrument && to.instrument_kind != -2)
        || from.instrument_kind == 19
        || to.instrument_kind == 19
    {
        return Err("instrument transfer requires supported built-in instruments");
    }
    let selected = from
        .parameter_instrument
        .as_ref()
        .ok_or("source instrument is unavailable")?;
    let device = selected
        .id
        .ok_or("source device has no identity in the script snapshot")?;
    let bypassed = from.instrument_off;
    let groupable = from.groupable_instrument;
    let kind = selected.kind;
    project
        .automation
        .transfer_instrument(source, target, copy)?;
    let cleared = project
        .sidechains
        .transfer_instrument(source, target, kind, bypassed)?;

    let budget = &mut project.instrument_copy_bytes;
    to.parameter_instrument = if copy {
        let mut instrument: Device = copy_snapshot(selected, budget)?;
        instrument.id = None;
        Some(instrument)
    } else {
        from.parameter_instrument.take()
    };
    to.instrument_kind = kind;
    to.instrument_off = bypassed;
    to.editable_instrument = true;
    to.groupable_instrument = groupable;
    to.external_midi = Default::default();

    transfer_snapshot(&mut project.racks, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rack_chains, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rack_layouts, source, target, copy, budget)?;
    transfer_snapshot(
        &mut project.instrument_restorations,
        source,
        target,
        copy,
        budget,
    )?;
    transfer_snapshot(&mut project.sample_infos, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rhythms, source, target, copy, budget)?;
    transfer_snapshot(&mut project.twins, source, target, copy, budget)?;
    transfer_snapshot(&mut project.mosaics, source, target, copy, budget)?;
    project.midi_roles.forget_track(target);
    if !copy {
        TrackOrder::stage(
            project,
            arrangement,
            &Edit::RemoveTrack {
                track_id: i64::from(source),
            },
        )?;
        project.midi_roles.forget_track(source);
    }
    project.sidechains.validate_graph(&project.tracks)?;

    Ok((
        DeviceMove {
            device,
            target,
            index: 0,
            copy,
        },
        json!({
            "index": 0, "sidechainCleared": cleared,
            "linksDropped": false, "sourceTrackRemoved": !copy
        }),
    ))
}

fn transfer_snapshot<T: Serialize + DeserializeOwned>(
    snapshots: &mut BTreeMap<u32, T>,
    source: u32,
    target: u32,
    copy: bool,
    budget: &mut usize,
) -> Result<(), &'static str> {
    let value = if copy {
        snapshots
            .get(&source)
            .map(|value| copy_snapshot(value, budget))
            .transpose()?
    } else {
        snapshots.remove(&source)
    };
    snapshots.remove(&target);
    if let Some(value) = value {
        snapshots.insert(target, value);
    }
    Ok(())
}

fn copy_snapshot<T: Serialize + DeserializeOwned>(
    value: &T,
    used: &mut usize,
) -> Result<T, &'static str> {
    let encoding = serde_json::to_vec(value).map_err(|_| "instrument snapshot is unavailable")?;
    *used += encoding.len();
    if *used > MAX_REQUEST {
        return Err("instrument copies exceed the script snapshot limit");
    }
    serde_json::from_slice(&encoding).map_err(|_| "instrument snapshot is unavailable")
}
