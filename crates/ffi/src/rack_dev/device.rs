// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::rack::{effect_name, effect_parameters, instrument_param_count, set_effect_param};
use ndms_effects::{Effect, ParameterInfo};

fn child(rack: &RackState, chain: i32, slot: i32) -> Option<&Child> {
    at(&at(&rack.chains, chain)?.effects, slot)
}

fn child_mut(rack: &mut RackState, chain: i32, slot: i32) -> Result<&mut Child> {
    at_mut(&mut at_mut(&mut rack.chains, chain)?.effects, slot)
}

pub(super) fn valid_mapping(chain: &Chain, slot: i32, parameter: i32) -> bool {
    let Ok(pos) = index(parameter) else {
        return false;
    };
    match slot {
        0.. => at(&chain.effects, slot)
            .map(effect_parameters)
            .and_then(|params| params.get(pos))
            .is_some_and(|p| p.flags & ParameterInfo::CONFIG == 0),
        -1 => instrument_param_count(&chain.instrument) > parameter,
        ..=-1000 => chain
            .midi
            .get((-1000_i64 - i64::from(slot)) as usize)
            .and_then(|child| ndms_midi_effects::MidiEffectKind::ALL.get(child.kind as usize))
            .and_then(|kind| kind.param(pos))
            .is_some(),
        _ => false,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_count(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> i32 {
    read(e, t, host, 0, |r| {
        i32::try_from(at(&r.chains, chain)?.effects.len()).ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_add_chain_device(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    kind: i32,
) -> i32 {
    edit(e, t, host, true, -1, |r| {
        if r.kind == RackKind::Midi {
            return Err(INVALID);
        }
        let devices = &mut at_mut(&mut r.chains, chain)?.effects;
        if devices.len() >= 1024 {
            return Err(INVALID);
        }
        let index = devices.len() as i32;
        let mut child = child_audio(kind)?;
        child.params = effect_parameters(&child)
            .iter()
            .map(|param| param.default)
            .collect();
        devices.push(child);
        Ok(index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_remove_chain_device(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        edit_rack_with_manifest(engine, t, host, true, |rack, manifest, owner| {
            let chain_i = index(chain)?;
            let pos = index(slot)?;
            let devices = &mut at_mut(&mut rack.chains, chain)?.effects;
            if pos >= devices.len() {
                return Err(INVALID);
            }
            let map = removal_map(devices.len(), pos)?;
            links::remap_children(manifest, owner, host, chain_i, false, &map)
                .map_err(|_| INVALID)?;
            devices.remove(pos);
            rack.mappings.retain_mut(|m| {
                if m.chain != chain || m.device < 0 {
                    return true;
                }
                if m.device == slot {
                    return false;
                }
                if m.device > slot {
                    m.device -= 1
                }
                true
            });
            Ok(1)
        })
        .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_move_chain_device(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    from: i32,
    to: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        edit_rack_with_manifest(engine, t, host, true, |rack, manifest, owner| {
            let chain = index(chain)?;
            let map = rack
                .move_child(chain, false, index(from)?, index(to)?)
                .map_err(|_| INVALID)?;
            links::remap_children(manifest, owner, host, chain, false, &map)
                .map_err(|_| INVALID)?;
            Ok(1)
        })
        .unwrap_or(0)
    })
}

fn duplicate(e: *mut NotaEngine, t: i32, host: i32, chain: i32, slot: i32, midi: bool) -> i32 {
    access(e, -1, -1, |engine| {
        edit_rack_with_manifest(engine, t, host, true, |rack, manifest, owner| {
            let chain_i = index(chain)?;
            let from = index(slot)?;
            let to = from.checked_add(1).ok_or(INVALID)?;
            let c = at(&rack.chains, chain).ok_or(INVALID)?;
            let count = if midi { c.midi.len() } else { c.effects.len() };
            rack.duplicate_child(chain_i, midi, from, to)
                .map_err(|_| INVALID)?;
            links::duplicate_child(manifest, owner, host, chain_i, midi, from, to, count)
                .map_err(|_| INVALID)?;
            Ok(to as i32)
        })
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_duplicate(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    duplicate(e, t, host, chain, slot, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_midi_duplicate(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    duplicate(e, t, host, chain, slot, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> *const c_char {
    read(e, t, host, c"".as_ptr(), |r| {
        Some(string_pointer(effect_name(child(r, chain, slot)?)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_builtin_kind(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    read(e, t, host, -1, |r| Some(child(r, chain, slot)?.kind))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_param_count(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    read(e, t, host, 0, |r| {
        i32::try_from(effect_parameters(child(r, chain, slot)?).len()).ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_param_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
) -> *const c_char {
    read(e, t, host, c"".as_ptr(), |r| {
        Some(string_pointer(
            at(effect_parameters(child(r, chain, slot)?), param)?.name,
        ))
    })
}

macro_rules! param_bound {
    ($function:ident, $field:ident, $default:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $function(
            e: *const NotaEngine,
            t: i32,
            host: i32,
            chain: i32,
            slot: i32,
            param: i32,
        ) -> f32 {
            read(e, t, host, $default, |r| {
                Some(at(effect_parameters(child(r, chain, slot)?), param)?.$field)
            })
        }
    };
}

param_bound!(nota_rackdev_chain_device_param_min, minimum, 0.);
param_bound!(nota_rackdev_chain_device_param_max, maximum, 1.);

fn param_default(kind: i32, count: usize, param: usize, meta: ParameterInfo) -> f32 {
    if kind == 16 && param == 10 && count <= 10 && count > 0 {
        0.
    } else {
        meta.default
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_param_get(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
) -> f32 {
    read(e, t, host, 0., |r| {
        let child = child(r, chain, slot)?;
        let p = index(param).ok()?;
        let meta = effect_parameters(child).get(p)?;
        Some(
            child
                .params
                .get(p)
                .copied()
                .unwrap_or_else(|| param_default(child.kind, child.params.len(), p, *meta)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_param_set(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
    value: f32,
) {
    edit(e, t, host, false, (), |r| {
        set_effect_param(child_mut(r, chain, slot)?, param, value)
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_chain_device_bypassed(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    bypassed: i32,
) {
    edit(e, t, host, false, (), |r| {
        child_mut(r, chain, slot)?.bypassed = bypassed != 0;
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_bypassed(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    read(e, t, host, 0, |r| {
        Some(i32::from(child(r, chain, slot)?.bypassed))
    })
}

/// # Safety
/// If supplied, out points to capacity writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_get_state(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    read(e, t, host, 0, |r| {
        Some(unsafe { write_bytes(child(r, chain, slot)?.payload.bytes()?, out, capacity, true) })
    })
}

/// # Safety
/// A positive size requires that data point to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_set_state(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    data: *const u8,
    size: i32,
) -> NotaResult {
    if e.is_null() {
        return NotaResult::InvalidArg;
    }
    let Ok(bytes) = (unsafe { input_bytes(data, size) }) else {
        return NotaResult::InvalidArg;
    };
    edit(e, t, host, true, NotaResult::Unknown, |r| {
        let child = child_mut(r, chain, slot)?;
        let dto = json!({"builtinKind": child.kind, "params": child.params});
        Effect::prepare_with_state(&dto, Some(bytes), 48_000, 128)
            .map_err(|_| NotaResult::Unknown)?;
        child.payload = Payload::Bytes(bytes.to_vec());
        Ok(NotaResult::Ok)
    })
}
