// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_racks::{
    Chain, Child, Payload, RackKind, RackState,
    links::{self, LinkOwner},
};
use serde_json::Value;

use super::{RackEdit, SessionError, bounded, set, update, validate_name};

mod child;

pub(super) fn apply(
    rack: &mut RackState,
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    edit: &RackEdit,
    chain_remap: &mut Option<Vec<Option<usize>>>,
) -> Result<bool, SessionError> {
    match edit {
        RackEdit::SetChainMix {
            chain,
            volume,
            pan,
            mute,
            solo,
            transpose,
        } => {
            let kind = rack.kind;
            let dest = at_mut(rack, *chain)?;
            let mut changed = update(&mut dest.mute, *mute) | update(&mut dest.solo, *solo);
            if kind == RackKind::Midi {
                if pan.is_some() {
                    return Err(SessionError::InvalidEdit("MIDI chains do not pan audio"));
                }
                if let Some(value) = volume {
                    changed |= set(
                        &mut dest.velocity_scale,
                        bounded(*value, 0.0, 2.0, "MIDI velocity scale outside 0..2")?,
                    );
                }
            } else {
                if let Some(value) = volume {
                    // RackCore.h:284 stores any gain.
                    let limit = f64::from(f32::MAX);
                    changed |= set(
                        &mut dest.gain,
                        bounded(*value, -limit, limit, "chain gain is not finite")?,
                    );
                }
                if let Some(value) = pan {
                    changed |= set(
                        &mut dest.pan,
                        bounded(*value, -1.0, 1.0, "chain pan outside -1..1")?,
                    );
                }
            }
            if let Some(value) = transpose {
                if kind != RackKind::Midi || !(-48..=48).contains(value) {
                    return Err(SessionError::InvalidEdit("unsupported chain transpose"));
                }
                changed |= set(&mut dest.transpose, i32::from(*value));
            }
            Ok(changed)
        }
        RackEdit::SetChainName { chain, name } => {
            validate_name(name)?;
            Ok(set(&mut at_mut(rack, *chain)?.name, name.clone()))
        }
        RackEdit::AddChain { instrument_kind } => {
            let kind = if rack.kind == RackKind::Audio {
                -1
            } else {
                instrument_kind.unwrap_or(-1)
            };
            add_chain(rack, instrument(rack.kind, kind)?, chain_remap)
        }
        RackEdit::AddHostedInstrumentChain { plugin_id } => {
            if !matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
                || !plugin_id.supports_role(true)
            {
                return Err(SessionError::InvalidEdit(
                    "expected a rack and a binary instrument",
                ));
            }
            let instrument = Child {
                plugin_id: plugin_id.to_string(),
                ..Child::default()
            };
            add_chain(rack, instrument, chain_remap)
        }
        RackEdit::RemoveChain { chain } => {
            let count = rack.chains.len();
            if rack.kind == RackKind::Midi && count <= 1 {
                return Err(SessionError::InvalidEdit("MIDI rack must keep one chain"));
            }
            let position = *chain;
            at_mut(rack, position)?;
            let map: Vec<_> = (0..count)
                .map(|index| (index != position).then(|| index - usize::from(index > position)))
                .collect();
            links::remap_chains(manifest, owner, host, &map)?;
            *chain_remap = Some(map);
            rack.chains.remove(position);
            rack.mappings.retain_mut(|mapping| {
                if mapping.chain == position as i32 {
                    return false;
                }
                if mapping.chain > position as i32 {
                    mapping.chain -= 1;
                }
                true
            });
            Ok(true)
        }
        RackEdit::SetChainInstrument {
            chain,
            instrument_kind,
        } => replace_instrument(rack, manifest, owner, host, *chain, *instrument_kind),
        RackEdit::SetChainTrigger { chain, note } => {
            if rack.kind != RackKind::Drum || *note > 127 {
                return Err(SessionError::InvalidEdit(
                    "trigger note requires a drum rack and note 0..127",
                ));
            }
            Ok(set(&mut at_mut(rack, *chain)?.trigger, i32::from(*note)))
        }
        RackEdit::SetChainPad {
            chain,
            choke,
            tune,
            decay,
        } => {
            if rack.kind != RackKind::Drum {
                return Err(SessionError::InvalidEdit(
                    "pad controls require a drum rack",
                ));
            }
            let chain = at_mut(rack, *chain)?;
            if choke.is_some_and(|value| value > 8)
                || tune.is_some_and(|value| !(-48..=48).contains(&value))
            {
                return Err(SessionError::InvalidEdit(
                    "pad choke group or tune is outside its range",
                ));
            }
            let decay = decay.map(super::unit).transpose()?;
            Ok(update(&mut chain.choke_group, choke.map(i32::from))
                | update(&mut chain.tune, tune.map(i32::from))
                | update(&mut chain.decay, decay))
        }
        RackEdit::SetChainZone {
            chain,
            key,
            velocity,
            select,
        } => {
            let kind = rack.kind;
            let chain = at_mut(rack, *chain)?;
            if kind == RackKind::Audio
                && (key.iter().any(Option::is_some)
                    || (velocity.iter().any(Option::is_some) && select.iter().any(Option::is_some)))
            {
                return Err(SessionError::InvalidEdit(
                    "audio racks use one select range and no key zone",
                ));
            }
            let mut changed = zone(&mut chain.key, *key)?;
            changed |= zone(&mut chain.velocity, *velocity)?;
            if kind == RackKind::Audio {
                changed |= zone(&mut chain.velocity, *select)?;
            } else {
                changed |= zone(&mut chain.select, *select)?;
            }
            Ok(changed)
        }
        RackEdit::AddChild { .. }
        | RackEdit::AddHostedEffect { .. }
        | RackEdit::RemoveChild { .. }
        | RackEdit::SetChildBypass { .. } => child::apply(rack, manifest, owner, host, edit),
        _ => unreachable!(),
    }
}

fn add_chain(
    rack: &mut RackState,
    instrument: Child,
    chain_remap: &mut Option<Vec<Option<usize>>>,
) -> Result<bool, SessionError> {
    let limit = if rack.kind == RackKind::Midi { 16 } else { 128 };
    if rack.chains.len() >= limit {
        return Err(SessionError::InvalidEdit("rack chain capacity reached"));
    }
    *chain_remap = Some((0..rack.chains.len()).map(Some).collect());
    rack.chains.push(Chain {
        instrument,
        ..Chain::default()
    });
    Ok(true)
}

pub(super) fn at_mut(rack: &mut RackState, chain: usize) -> Result<&mut Chain, SessionError> {
    rack.chains
        .get_mut(chain)
        .ok_or(SessionError::InvalidEdit("unknown rack chain"))
}

fn zone(dest: &mut [i32; 2], bounds: [Option<u8>; 2]) -> Result<bool, SessionError> {
    if bounds == [None, None] {
        return Ok(false);
    }
    let low = bounds[0].map_or(dest[0], i32::from);
    let high = bounds[1].map_or(dest[1], i32::from);
    if !(0..=127).contains(&low) || !(0..=127).contains(&high) {
        return Err(SessionError::InvalidEdit(
            "rack zone extends outside 0..127",
        ));
    }
    Ok(set(dest, [low.min(high), high]))
}

fn instrument(rack: RackKind, kind: i32) -> Result<Child, SessionError> {
    if kind == -1 {
        return Ok(Child::default());
    }
    if rack == RackKind::Instrument && kind == 4 {
        return Ok(Child {
            kind,
            payload: Payload::Rack(Box::new(RackState::empty(RackKind::Drum))),
            ..Child::default()
        });
    }
    if rack != RackKind::Midi
        && !matches!(kind, 3 | 4 | 20)
        && ndms_instruments::REGISTRATIONS
            .iter()
            .any(|entry| entry.kind == kind)
    {
        return Ok(Child {
            kind,
            ..Child::default()
        });
    }
    Err(SessionError::InvalidEdit(
        "instrument kind is not available in this rack",
    ))
}

fn replace_instrument(
    rack: &mut RackState,
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    position: usize,
    kind: i32,
) -> Result<bool, SessionError> {
    if rack.kind == RackKind::Midi {
        return Err(SessionError::InvalidEdit(
            "rack chain cannot hold an instrument",
        ));
    }
    let replacement = instrument(rack.kind, kind)?;
    let chain = at_mut(rack, position)?;
    if chain.instrument == replacement && chain.sampler.is_none() {
        return Ok(false);
    }
    if let Some(nested) = chain.instrument.payload.rack() {
        let nested_host = -100_000 - position as i32;
        links::remap_chains(
            manifest,
            owner,
            nested_host,
            &vec![None; nested.chains.len()],
        )?;
    }
    clear_instrument_addresses(manifest, owner, host, position);
    rack.replace_chain_instrument(position, replacement)?;
    Ok(true)
}

fn clear_instrument_addresses(
    manifest: &mut Value,
    edited_track: LinkOwner,
    host: i32,
    chain: usize,
) {
    let chain = Some(chain as u64);
    let host = SubAddress {
        host: i64::from(host),
        chain,
    };
    {
        let track = crate::device::bus_mut(manifest, edited_track);
        if let Some(rows) = track["automation"].as_array_mut() {
            rows.retain(|row| !host.matches(row, "deviceIndex", "chain", "slot"));
        }
        if let Some(rows) = track["nestedSidechains"].as_array_mut() {
            rows.retain(|row| !host.matches(row, "host", "chain", "slot"));
        }
    }
    if let Some(tracks) = manifest["tracks"].as_array_mut() {
        for (index, track) in tracks.iter_mut().enumerate() {
            clear_cv(track, LinkOwner::Track(index), edited_track, host);
        }
    }
    if let Some(master) = manifest.get_mut("master") {
        clear_cv(master, LinkOwner::Master, edited_track, host);
    }
}

#[derive(Clone, Copy)]
struct SubAddress {
    host: i64,
    chain: Option<u64>,
}

impl SubAddress {
    fn matches(self, row: &Value, host: &str, chain: &str, slot: &str) -> bool {
        row[host].as_i64().unwrap_or(-1) == self.host
            && row[chain].as_u64() == self.chain
            && row[slot].as_i64().unwrap_or(-1) == -1
    }
}

fn clear_cv(bus: &mut Value, index: LinkOwner, track: LinkOwner, removed: SubAddress) {
    if let Some(rows) = bus.get_mut("cvLinks").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            let target = match row["targetTrack"].as_i64().unwrap_or(-1) {
                -1 => Some(index),
                -2 => Some(LinkOwner::Master),
                track => usize::try_from(track).ok().map(LinkOwner::Track),
            };
            !(index == track && removed.matches(row, "sourceDevice", "sourceChain", "sourceSlot")
                || target == Some(track)
                    && removed.matches(row, "device", "targetChain", "targetSlot"))
        });
    }
}
