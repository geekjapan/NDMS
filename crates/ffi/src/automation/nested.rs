// SPDX-License-Identifier: AGPL-3.0-only
// Nested lane addressing adapted from Nota's EngineAutomation.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::c_char;

use ndms_midi_effects::MidiEffectKind;
use serde_json::json;

use super::{Owner, builtin_param_is_configuration, list, list_mut, signed};
use crate::{NotaEngine, NotaResult, access, state::Engine};

const MIDI_SLOT_BASE: i32 = -1000;

#[derive(Clone, Copy)]
struct Address {
    target: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
}

impl Address {
    fn resolve(self, engine: &Engine, track: i32, id: &str) -> Option<i32> {
        let rack = crate::rack::read_rack(engine, track, self.host).ok()?;
        let chain = rack.chains.get(usize::try_from(self.chain).ok()?)?;
        match self.target {
            2 => {
                let child = chain.effects.get(usize::try_from(self.slot).ok()?)?;
                let index = usize::try_from(self.param).ok()?;
                let parameter = crate::rack::effect_parameters(child).get(index)?;
                (!builtin_param_is_configuration(child.kind as u32, index, parameter))
                    .then_some(self.param)
            }
            3 if !id.is_empty() => {
                if self.slot == -1 {
                    let child = &chain.instrument;
                    if !child.plugin_id.is_empty() {
                        return Some(-1);
                    }
                    let count = crate::rack::instrument_param_count(child);
                    (0..count)
                        .find(|index| crate::rack::instrument_param_id(child, *index) == Some(id))
                } else {
                    let child = chain.effects.get(usize::try_from(self.slot).ok()?)?;
                    (!child.plugin_id.is_empty()).then_some(-1)
                }
            }
            4 => {
                let index =
                    usize::try_from(i64::from(MIDI_SLOT_BASE) - i64::from(self.slot)).ok()?;
                let child = chain.midi.get(index)?;
                let kind = MidiEffectKind::ALL.get(usize::try_from(child.kind).ok()?)?;
                (usize::try_from(self.param).ok()? < kind.param_count()).then_some(self.param)
            }
            _ => None,
        }
    }
}

/// # Safety
/// A non-null parameter ID must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_add_nested_automation_lane(
    handle: *mut NotaEngine,
    track: i32,
    target: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
    parameter_id: *const c_char,
) -> i32 {
    let Ok(id) = (unsafe { crate::rack::text_or_empty(parameter_id) }) else {
        return -1;
    };
    access(handle, -1, -1, |engine| {
        let Some(owner) = Owner::resolve(engine, track) else {
            return -1;
        };
        let address = Address {
            target,
            host,
            chain,
            slot,
            param,
        };
        let Some(resolved_param) = address.resolve(engine, track, id) else {
            return -1;
        };
        let row = owner.view(engine.document().manifest());
        if let Some(index) = list(&row["automation"]).iter().position(|lane| {
            signed(&lane["target"], 0) == target
                && signed(&lane["deviceIndex"], -1) == host
                && signed(&lane["chain"], -1) == chain
                && signed(&lane["slot"], -1) == slot
                && if target == 3 {
                    lane["pluginParamId"].as_str() == Some(id)
                } else {
                    signed(&lane["paramIndex"], -1) == param
                }
        }) {
            return i32::try_from(index).unwrap_or(-1);
        }
        engine
            .edit_manifest(|manifest| {
                let lanes = list_mut(&mut owner.edit(manifest)["automation"])?;
                let index = i32::try_from(lanes.len()).map_err(|_| NotaResult::Unknown)?;
                let mut lane = json!({"target":target, "deviceIndex":host, "chain":chain,
                "slot":slot, "paramIndex":resolved_param, "points":[]});
                if target == 3 {
                    lane["pluginParamId"] = json!(id);
                }
                lanes.push(lane);
                Ok(index)
            })
            .unwrap_or(-1)
    })
}
