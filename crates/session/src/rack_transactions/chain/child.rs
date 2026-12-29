// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_midi_effects::MidiEffectKind;
use ndms_racks::{
    Child, RackKind, RackState,
    links::{self, LinkOwner},
};
use serde_json::Value;

use super::{RackEdit, SessionError, at_mut, set};
use crate::DeviceKind;

pub(super) fn apply(
    rack: &mut RackState,
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    edit: &RackEdit,
) -> Result<bool, SessionError> {
    match *edit {
        RackEdit::AddChild {
            chain,
            kind,
            builtin_kind,
        } => {
            let list = children(rack, chain, kind)?;
            if list.len() >= 1024 {
                return Err(SessionError::InvalidEdit("rack child capacity reached"));
            }
            let parameters = match kind {
                DeviceKind::Audio if !matches!(builtin_kind, 5 | 28) => {
                    ndms_effects::builtin_parameters(builtin_kind as u32)
                        .ok_or_else(unsupported)?
                        .iter()
                        .map(|parameter| parameter.default)
                        .collect()
                }
                DeviceKind::Midi => {
                    let effect = MidiEffectKind::ALL
                        .get(builtin_kind as usize)
                        .ok_or_else(unsupported)?;
                    (0..effect.param_count())
                        .filter_map(|index| effect.param(index).map(|parameter| parameter.default))
                        .collect()
                }
                _ => return Err(unsupported()),
            };
            list.push(Child {
                kind: builtin_kind,
                params: parameters,
                ..Child::default()
            });
            Ok(true)
        }
        RackEdit::AddHostedEffect { chain, plugin_id } => {
            if rack.kind != RackKind::Audio || !plugin_id.supports_role(false) {
                return Err(unsupported());
            }
            let list = children(rack, chain, DeviceKind::Audio)?;
            if list.len() >= 1024 {
                return Err(SessionError::InvalidEdit("rack child capacity reached"));
            }
            list.push(Child {
                plugin_id: plugin_id.to_string(),
                bypassed: true,
                ..Child::default()
            });
            Ok(true)
        }
        RackEdit::RemoveChild { chain, kind, slot } => {
            let list = children(rack, chain, kind)?;
            if slot >= list.len() {
                return Err(unknown());
            }
            let map: Vec<_> = (0..list.len())
                .map(|index| (index != slot).then(|| index - usize::from(index > slot)))
                .collect();
            let midi = kind == DeviceKind::Midi;
            links::remap_children(manifest, owner, host, chain, midi, &map)?;
            list.remove(slot);
            rack.mappings.retain_mut(|mapping| {
                if mapping.chain != chain as i32 {
                    return true;
                }
                let position = if midi {
                    usize::try_from(-1000_i64 - i64::from(mapping.device)).ok()
                } else {
                    usize::try_from(mapping.device).ok()
                };
                if position == Some(slot) {
                    return false;
                }
                if position.is_some_and(|index| index > slot) {
                    mapping.device += if midi { 1 } else { -1 };
                }
                true
            });
            Ok(true)
        }
        RackEdit::SetChildBypass {
            chain,
            kind,
            slot,
            bypassed,
        } => {
            let child = children(rack, chain, kind)?
                .get_mut(slot)
                .ok_or_else(unknown)?;
            if !bypassed
                && (!child.plugin_id.is_empty() || kind == DeviceKind::Audio && child.kind == 28)
            {
                return Err(SessionError::InvalidEdit(
                    "hosted and Custom rack effects cannot be enabled by a rack edit",
                ));
            }
            Ok(set(&mut child.bypassed, bypassed))
        }
        _ => unreachable!(),
    }
}

fn children(
    rack: &mut RackState,
    chain: usize,
    kind: DeviceKind,
) -> Result<&mut Vec<Child>, SessionError> {
    let rack_kind = rack.kind;
    let row = at_mut(rack, chain)?;
    match kind {
        DeviceKind::Audio if rack_kind != RackKind::Midi => Ok(&mut row.effects),
        DeviceKind::Midi
            if rack_kind == RackKind::Midi || (rack_kind == RackKind::Instrument && chain < 16) =>
        {
            Ok(&mut row.midi)
        }
        _ => Err(unsupported()),
    }
}

fn unsupported() -> SessionError {
    SessionError::InvalidEdit("unsupported rack child type or placement")
}
fn unknown() -> SessionError {
    SessionError::InvalidEdit("unknown rack child")
}
