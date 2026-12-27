// SPDX-License-Identifier: AGPL-3.0-only
// Rack tool contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    DeviceKind, RackEdit,
    rack_layout::{ChainLayout, MidiDeviceLayout, RackKind, RackLayout, RackState},
};

pub(crate) const MAX_LAYOUT_BYTES: usize = 512 * 1024;

pub(crate) fn capture(rack: &RackState, budget: &mut usize) -> Option<RackLayout> {
    fn charge(rack: &RackState, mut remaining: usize) -> Option<usize> {
        remaining = remaining.checked_sub(128)?;
        for chain in &rack.chains {
            remaining =
                remaining.checked_sub(192 + 6 * chain.name.len() + 48 * chain.midi.len())?;
            if let Some(nested) = chain.instrument.payload.rack()
                && chain.instrument.kind == 4
                && nested.kind == RackKind::Drum
            {
                remaining = charge(nested, remaining)?;
            }
        }
        Some(remaining)
    }
    *budget = charge(rack, *budget)?;
    Some(RackLayout::from(rack))
}

pub(crate) fn stage(layout: Option<&mut RackLayout>, family: DeviceKind, edit: &RackEdit) {
    let Some(rack) = layout else { return };
    let midi = family == DeviceKind::Midi;
    let update_zone = |zone: &mut [i32; 2], bounds: [Option<u8>; 2]| {
        if bounds == [None, None] {
            return;
        }
        let lo = bounds[0].map_or(zone[0], i32::from);
        let hi = bounds[1].map_or(zone[1], i32::from);
        *zone = [lo.min(hi), hi];
    };
    match edit {
        RackEdit::SetRackGain { volume } => rack.volume = *volume as f32,
        RackEdit::SetRackMode { mode } => rack.mode = i32::from(*mode),
        RackEdit::SetDryWet { value } => rack.dry_wet = *value as f32,
        RackEdit::SetSelector { selector } => rack.selector = *selector as f32,
        RackEdit::SetMidiOutput { merge, thru } => {
            rack.merge = merge.unwrap_or(rack.merge);
            rack.thru = thru.unwrap_or(rack.thru);
        }
        RackEdit::SetInstrumentBehavior { mono, glide } => {
            rack.mono = mono.unwrap_or(rack.mono);
            rack.glide = glide.map_or(rack.glide, |value| value as f32);
        }
        RackEdit::SetChainMix {
            chain,
            volume,
            pan,
            mute,
            solo,
            transpose,
        } => {
            let Some(chain) = rack.chains.get_mut(*chain) else {
                return;
            };
            let gain = if midi {
                &mut chain.velocity_scale
            } else {
                &mut chain.gain
            };
            *gain = volume.map_or(*gain, |value| value as f32);
            chain.pan = pan.map_or(chain.pan, |value| value as f32);
            chain.mute = mute.unwrap_or(chain.mute);
            chain.solo = solo.unwrap_or(chain.solo);
            chain.transpose = transpose.map_or(chain.transpose, i32::from);
        }
        RackEdit::SetChainName { chain, name } => {
            if let Some(chain) = rack.chains.get_mut(*chain) {
                chain.name.clone_from(name);
            }
        }
        RackEdit::SetChainTrigger { chain, note } => {
            if let Some(chain) = rack.chains.get_mut(*chain) {
                chain.trigger = i32::from(*note);
            }
        }
        RackEdit::SetChainZone {
            chain,
            key,
            velocity,
            select,
        } => {
            let Some(chain) = rack.chains.get_mut(*chain) else {
                return;
            };
            update_zone(&mut chain.key, *key);
            update_zone(&mut chain.velocity, *velocity);
            if family == DeviceKind::Audio {
                update_zone(&mut chain.velocity, *select);
            } else {
                update_zone(&mut chain.select, *select);
            }
        }
        RackEdit::AddChain { instrument_kind } => {
            let kind = instrument_kind.unwrap_or(-2);
            rack.chains.push(ChainLayout {
                instrument_kind: kind,
                nested_drum: new_drum(kind),
                ..ChainLayout::default()
            });
        }
        RackEdit::RemoveChain { chain } => {
            rack.chains.remove(*chain);
        }
        RackEdit::DuplicateChain { chain, index } => {
            let copy = rack.chains[*chain].clone();
            rack.chains.insert(*index, copy);
        }
        RackEdit::SetChainInstrument {
            chain,
            instrument_kind,
        } => {
            let chain = &mut rack.chains[*chain];
            chain.instrument_kind = *instrument_kind;
            chain.nested_drum = new_drum(*instrument_kind);
        }
        RackEdit::AddChild {
            chain,
            kind: DeviceKind::Midi,
            builtin_kind,
        } if midi => {
            rack.chains[*chain].midi_devices.push(MidiDeviceLayout {
                kind: *builtin_kind,
                bypassed: false,
            });
        }
        RackEdit::RemoveChild {
            chain,
            kind: DeviceKind::Midi,
            slot,
        } if midi => {
            rack.chains[*chain].midi_devices.remove(*slot);
        }
        RackEdit::MoveChild {
            chain,
            kind: DeviceKind::Midi,
            slot,
            index,
        } if midi => {
            let devices = &mut rack.chains[*chain].midi_devices;
            let device = devices.remove(*slot);
            devices.insert(*index, device);
        }
        RackEdit::SetChildBypass {
            chain,
            kind: DeviceKind::Midi,
            slot,
            bypassed,
        } if midi => {
            rack.chains[*chain].midi_devices[*slot].bypassed = *bypassed;
        }
        _ => (),
    }
}

fn new_drum(kind: i32) -> Option<Box<RackLayout>> {
    (kind == 4).then(|| Box::new(RackLayout::empty(RackKind::Drum)))
}

#[cfg(feature = "worker")]
pub(crate) fn query(
    project: &crate::project_view::ProjectView,
    name: &str,
    encoded: &[u8],
) -> Result<serde_json::Value, &'static str> {
    use ndms_mcp::RackLayoutView;
    use ndms_session::rack_layout::{DRUM_BASE, MIDI_BASE};
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Instrument {
        track_id: u32,
        #[serde(default)]
        nested_chain: Option<i32>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Effect {
        track_id: u32,
        device_index: i32,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Midi {
        track_id: u32,
        midi_index: i32,
    }

    let (view, layout) = match name {
        "get_rack" => {
            let args: Instrument =
                serde_json::from_slice(encoded).map_err(|_| "invalid get_rack arguments")?;
            let top = project.track_rack_layout(args.track_id)?;
            let layout = match args
                .nested_chain
                .and_then(|chain| usize::try_from(chain).ok())
            {
                Some(chain) => top.and_then(|rack| rack.nested(chain)),
                None => top,
            };
            (RackLayoutView::Instrument, layout)
        }
        "get_effect_rack" => {
            let args: Effect =
                serde_json::from_slice(encoded).map_err(|_| "invalid get_effect_rack arguments")?;
            let track = args.track_id;
            let layout = match args.device_index {
                host if host <= DRUM_BASE => project
                    .track_rack_layout(track)?
                    .and_then(|rack| rack.nested((DRUM_BASE - host) as usize)),
                host if host <= MIDI_BASE => project.insert_rack_layout(
                    track,
                    DeviceKind::Midi,
                    (MIDI_BASE - host) as usize,
                )?,
                -1 => project.track_rack_layout(track)?,
                slot @ 0.. => {
                    project.insert_rack_layout(track, DeviceKind::Audio, slot as usize)?
                }
                _ => None,
            };
            (RackLayoutView::Effect, layout)
        }
        "get_midi_rack" => {
            let args: Midi =
                serde_json::from_slice(encoded).map_err(|_| "invalid get_midi_rack arguments")?;
            let layout = match usize::try_from(args.midi_index) {
                Ok(slot) => project.insert_rack_layout(args.track_id, DeviceKind::Midi, slot)?,
                Err(_) => None,
            };
            (RackLayoutView::Midi, layout)
        }
        _ => return Err("unknown rack query"),
    };
    Ok(view.format(layout))
}
