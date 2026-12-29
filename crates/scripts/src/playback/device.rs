// SPDX-License-Identifier: AGPL-3.0-only
// Device command arguments adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_session::{DeviceKind, TrackId};
use serde::{Deserialize, Serialize};

use crate::{ProjectView, script_track_id};

// Keep the command bound to the exact slot and processor shown for confirmation.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProcessorCommand {
    Audio {
        kind: u32,
        id: u32,
        int_arg: i32,
        float_arg: f32,
    },
    RestartArp,
}

impl ProjectView {
    fn processor(&self, track: TrackId, chain: DeviceKind, slot: usize) -> Option<u32> {
        let devices = if track == TrackId::MASTER {
            (chain == DeviceKind::Audio).then_some(&self.master_devices)?
        } else {
            let id = script_track_id(track)?;
            let owner = self.tracks.iter().find(|t| t.id == id)?;
            match chain {
                DeviceKind::Audio => &owner.audio_devices,
                DeviceKind::Midi
                    if owner.kind == "instrument"
                        && owner.editable_instrument
                        && !owner.instrument_off
                        && owner
                            .parameter_instrument
                            .as_ref()
                            .is_some_and(|node| DeviceKind::is_instrument_leaf(node.kind)) =>
                {
                    &owner.midi_effects
                }
                _ => return None,
            }
        };
        let device = devices.0.as_ref()?.get(slot)?;
        if device.hosted || device.bypassed || device.rack.is_some() {
            return None;
        }
        u32::try_from(device.kind).ok()
    }
}

impl ProcessorCommand {
    pub(super) fn valid(self, project: &ProjectView, track: TrackId, slot: usize) -> bool {
        match self {
            Self::Audio {
                kind,
                id,
                int_arg,
                float_arg,
            } => {
                project.processor(track, DeviceKind::Audio, slot) == Some(kind)
                    && DeviceKind::accepts_processor_command(kind, id, int_arg, float_arg)
            }
            Self::RestartArp => project.processor(track, DeviceKind::Midi, slot) == Some(0),
        }
    }
}

#[cfg(feature = "worker")]
pub(super) fn parse(
    args: &str,
    project: &ProjectView,
) -> Result<super::PlaybackAction, &'static str> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Address {
        track: TrackId,
        chain: String,
        #[serde(rename = "rack")]
        _rack: Option<()>,
        #[serde(default)]
        index: usize,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        device: Address,
        action: Option<String>,
        id: Option<i32>,
        #[serde(default)]
        int_arg: i32,
        #[serde(default)]
        float_arg: f32,
    }
    let Input {
        device:
            Address {
                track,
                chain,
                index: slot,
                ..
            },
        action,
        id,
        int_arg,
        float_arg,
    } = serde_json::from_str(args).map_err(|_| "invalid device action arguments")?;
    let chain = match chain.trim().to_ascii_lowercase().as_str() {
        "audio" => DeviceKind::Audio,
        "midi" => DeviceKind::Midi,
        _ => return Err("expected a top-level audio or MIDI insert"),
    };
    let command = match (chain, action.as_deref(), id) {
        (DeviceKind::Audio, None, Some(id)) => ProcessorCommand::Audio {
            kind: project
                .processor(track, chain, slot)
                .ok_or("expected an enabled built-in insert")?,
            id: u32::try_from(id).map_err(|_| "invalid device action id")?,
            int_arg,
            float_arg,
        },
        (DeviceKind::Midi, Some(name), None)
            if name.eq_ignore_ascii_case("restart") && int_arg == 0 && float_arg == 0.0 =>
        {
            ProcessorCommand::RestartArp
        }
        _ => return Err("expected a numbered built-in audio command or Arp restart"),
    };
    Ok(super::PlaybackAction::Device {
        track,
        slot,
        command,
    })
}
