// SPDX-License-Identifier: AGPL-3.0-only
// Rack tool arguments follow Nota DAW Team and contributors (2026).

use ndms_session::{DeviceId, DeviceKind, RackEdit, parse_rack_midi_note};
use serde_json::{Value, json};

use crate::{effect_rack::RackChains, project_view::ProjectView, wire::Edit};

const MAX_CHAINS: usize = 16;
const MAX_CHAIN_DEVICES: usize = 1024;
const MIDI: DeviceKind = DeviceKind::Midi;

pub(crate) struct StagedMidiRack {
    pub(crate) track_id: u32,
    pub(crate) index: usize,
    pub(crate) expected: Option<DeviceId>,
    pub(crate) edits: [Option<RackEdit>; 2],
}

impl StagedMidiRack {
    #[cfg(feature = "worker")]
    pub(crate) fn changed(&self) -> bool {
        self.edits[0].is_some()
    }
}

impl Edit {
    pub(crate) fn stage_midi_rack(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(StagedMidiRack, Value)>, &'static str> {
        let (track_id, index, chain_index) = match *self {
            Self::SetMidiRackChainBypass {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::SetMidiRackChainMix {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::SetMidiRackChainName {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::SetMidiRackChainZone {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::DuplicateMidiRackChain {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::RemoveMidiRackChain {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::AddMidiRackChainDevice {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::MoveMidiRackChainDevice {
                track_id,
                midi_index,
                chain,
                ..
            }
            | Self::RemoveMidiRackChainDevice {
                track_id,
                midi_index,
                chain,
                ..
            } => (track_id, midi_index, Some(chain)),
            Self::SetMidiRackMode {
                track_id,
                midi_index,
                ..
            }
            | Self::SetMidiRackOutput {
                track_id,
                midi_index,
                ..
            }
            | Self::SetMidiRackSelector {
                track_id,
                midi_index,
                ..
            }
            | Self::AddMidiRackChain {
                track_id,
                midi_index,
                ..
            } => (track_id, midi_index, None),
            _ => return Ok(None),
        };
        let rack = project.insert_rack_mut(track_id, MIDI, index)?;
        let RackChains::Midi(chains) = &mut rack.chains else {
            return Err("expected a built-in MIDI rack");
        };
        let mut staged = StagedMidiRack {
            track_id,
            index,
            expected: rack.id,
            edits: [None, None],
        };
        if let Some(chain) = chain_index
            && chain >= chains.len()
        {
            return Err("unknown MIDI rack chain");
        }

        let mut reply = Value::Null;
        let edit = match *self {
            Self::SetMidiRackChainBypass {
                chain,
                device,
                bypassed,
                ..
            } => {
                ensure_child(&chains[chain], device)?;
                RackEdit::SetChildBypass {
                    chain,
                    kind: MIDI,
                    slot: device,
                    bypassed,
                }
            }
            Self::SetMidiRackChainMix {
                chain,
                mute,
                solo,
                transpose,
                vel_scale,
                ..
            } => {
                if vel_scale.is_some_and(|value| !(0. ..=2.).contains(&value)) {
                    return Err("MIDI velocity scale outside 0..2");
                }
                RackEdit::SetChainMix {
                    chain,
                    volume: vel_scale,
                    pan: None,
                    mute,
                    solo,
                    transpose: transpose.map(|value| value.clamp(-48, 48) as i16),
                }
            }
            Self::SetMidiRackChainName {
                chain, ref name, ..
            } => RackEdit::SetChainName {
                chain,
                name: chain_name(name)?,
            },
            Self::SetMidiRackChainZone {
                chain,
                ref key_lo,
                ref key_hi,
                vel_lo,
                vel_hi,
                sel_lo,
                sel_hi,
                ..
            } => RackEdit::SetChainZone {
                chain,
                key: [
                    key_endpoint(key_lo.as_deref())?,
                    key_endpoint(key_hi.as_deref())?,
                ],
                velocity: [midi_endpoint(vel_lo)?, midi_endpoint(vel_hi)?],
                select: [midi_endpoint(sel_lo)?, midi_endpoint(sel_hi)?],
            },
            Self::SetMidiRackMode { ref mode, .. } => RackEdit::SetRackMode {
                mode: match mode.trim().to_ascii_lowercase().as_str() {
                    "parallel" => 0,
                    "select" => 2,
                    _ => return Err("MIDI rack mode must be parallel or select"),
                },
            },
            Self::SetMidiRackOutput { merge, thru, .. } => RackEdit::SetMidiOutput { merge, thru },
            Self::SetMidiRackSelector { value, .. } => RackEdit::SetSelector {
                selector: f64::from(value.clamp(0, 127)) / 127.,
            },
            Self::AddMidiRackChain { ref name, .. } => {
                let chain = chains.len();
                if chain >= MAX_CHAINS {
                    return Ok(Some((staged, json!(-1))));
                }
                if let Some(name) = name.as_ref().filter(|name| !name.is_empty()) {
                    staged.edits[1] = Some(RackEdit::SetChainName {
                        chain,
                        name: chain_name(name)?,
                    });
                }
                chains.push(Vec::new());
                reply = json!(chain);
                RackEdit::AddChain {
                    instrument_kind: None,
                }
            }
            Self::DuplicateMidiRackChain { chain, .. } => {
                if chains.len() >= MAX_CHAINS {
                    return Ok(Some((staged, json!(-1))));
                }
                ensure_chain(&chains[chain])?;
                let index = chain + 1;
                chains.insert(index, chains[chain].clone());
                reply = json!(index);
                RackEdit::DuplicateChain { chain, index }
            }
            Self::RemoveMidiRackChain { chain, .. } => {
                if chains.len() <= 1 {
                    return Ok(Some((staged, json!(false))));
                }
                ensure_chain(&chains[chain])?;
                chains.remove(chain);
                reply = json!(true);
                RackEdit::RemoveChain { chain }
            }
            Self::AddMidiRackChainDevice { chain, kind, .. } => {
                if kind == 6 || !MIDI.supports_builtin_effect(kind) {
                    return Err("unsupported MIDI rack child kind");
                }
                let devices = &mut chains[chain];
                let slot = devices.len();
                if slot >= MAX_CHAIN_DEVICES {
                    return Err("MIDI rack child capacity reached");
                }
                devices.push(true);
                reply = json!(slot);
                RackEdit::AddChild {
                    chain,
                    kind: MIDI,
                    builtin_kind: kind,
                }
            }
            Self::MoveMidiRackChainDevice {
                chain, from, to, ..
            } => {
                let devices = &mut chains[chain];
                ensure_child(devices, from)?;
                ensure_child(devices, to)?;
                if from == to {
                    return Ok(Some((staged, json!(true))));
                }
                ensure_chain(&devices[from.min(to)..=from.max(to)])?;
                let moved = devices.remove(from);
                devices.insert(to, moved);
                reply = json!(true);
                RackEdit::MoveChild {
                    chain,
                    kind: MIDI,
                    slot: from,
                    index: to,
                }
            }
            Self::RemoveMidiRackChainDevice { chain, device, .. } => {
                ensure_child(&chains[chain], device)?;
                chains[chain].remove(device);
                reply = json!(true);
                RackEdit::RemoveChild {
                    chain,
                    kind: MIDI,
                    slot: device,
                }
            }
            _ => unreachable!("operation classified as MIDI rack edit"),
        };
        if let Some(controls) = &mut rack.controls {
            controls.stage_structure(&edit)?;
        }
        crate::rack_grouping::observe_rack_edit(&mut rack.restoration, &edit);
        crate::rack_reads::stage(rack.layout.as_mut(), MIDI, &edit);
        if let Some(rename) = &staged.edits[1] {
            crate::rack_reads::stage(rack.layout.as_mut(), MIDI, rename);
        }
        project.automation.after_rack_edit(track_id, &edit);
        staged.edits[0] = Some(edit);
        Ok(Some((staged, reply)))
    }
}

fn ensure_child(children: &[bool], index: usize) -> Result<(), &'static str> {
    match children.get(index) {
        Some(true) => Ok(()),
        Some(false) => Err("unsupported MIDI rack child"),
        None => Err("unknown MIDI rack child"),
    }
}

fn ensure_chain(children: &[bool]) -> Result<(), &'static str> {
    if children.contains(&false) {
        return Err("MIDI rack chain contains an unsupported child");
    }
    Ok(())
}

fn chain_name(name: &str) -> Result<String, &'static str> {
    if name.contains('\0') || name.len() > 64 * 1024 {
        return Err("MIDI rack name is too large or contains NUL");
    }
    Ok(name.to_owned())
}

fn key_endpoint(value: Option<&str>) -> Result<Option<u8>, &'static str> {
    value
        .map(|note| parse_rack_midi_note(note).ok_or("invalid MIDI rack note"))
        .transpose()
}

fn midi_endpoint(value: Option<u8>) -> Result<Option<u8>, &'static str> {
    if value.is_some_and(|value| value > 127) {
        return Err("MIDI rack zone endpoint outside 0..127");
    }
    Ok(value)
}
