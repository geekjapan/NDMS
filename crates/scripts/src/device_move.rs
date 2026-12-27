// SPDX-License-Identifier: AGPL-3.0-only
// Transfer contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, DeviceId, DeviceKind, TrackId};
use serde_json::{Value, json};

use crate::{
    ScriptError,
    project_view::{Device, ProjectView, Track},
    track_order::resolve_track,
    wire::Edit,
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
            return Err("instrument transfers are unavailable");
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
