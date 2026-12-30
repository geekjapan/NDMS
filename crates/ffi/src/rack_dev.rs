// SPDX-License-Identifier: AGPL-3.0-only
// ABI based on Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ffi::c_char, ptr, slice};

use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState, links};
use serde_json::json;

use crate::tracks::identity::{Edit, List, with_edit};
use crate::{
    NotaEngine, NotaResult, access,
    rack::{
        child_audio, child_instrument, edit_rack, edit_rack_with_manifest,
        rack_string as string_pointer, read_rack, removal_map, text_or_empty,
    },
};

mod device;
pub(crate) use device::nota_rackdev_chain_device_param_set;
#[cfg(test)]
pub(crate) use device::{nota_rackdev_chain_device_get_state, nota_rackdev_chain_device_set_state};
pub(crate) mod instrument;
mod mosaic;
pub(crate) mod plugin;
mod transfer;
type Result<T> = std::result::Result<T, NotaResult>;
const INVALID: NotaResult = NotaResult::InvalidArg;

fn read<T: Copy>(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    default: T,
    inspect: impl FnOnce(&RackState) -> Option<T>,
) -> T {
    access(e, default, default, |engine| {
        read_rack(engine, t, host)
            .ok()
            .and_then(|rack| inspect(&rack))
            .unwrap_or(default)
    })
}

fn edit<T: Copy>(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    checkpoint: bool,
    default: T,
    apply: impl FnOnce(&mut RackState) -> Result<T>,
) -> T {
    access(e, default, default, |engine| {
        edit_rack(engine, t, host, checkpoint, apply).unwrap_or(default)
    })
}

fn index(value: i32) -> Result<usize> {
    usize::try_from(value).map_err(|_| INVALID)
}

fn at<T>(items: &[T], pos: i32) -> Option<&T> {
    items.get(usize::try_from(pos).ok()?)
}

fn at_mut<T>(items: &mut [T], pos: i32) -> Result<&mut T> {
    items.get_mut(index(pos)?).ok_or(INVALID)
}

fn finite(value: f32) -> Result<f32> {
    value.is_finite().then_some(value).ok_or(INVALID)
}

fn chain_limit(kind: RackKind) -> usize {
    if kind == RackKind::Midi { 16 } else { 128 }
}

fn chain_instrument(rack: &RackState, host: i32, kind: i32) -> Result<Child> {
    match (rack.kind, kind) {
        (RackKind::Audio | RackKind::Midi, _) | (_, -1) => Ok(Child::default()),
        (RackKind::Instrument, 4) if host == -1 => child_instrument(kind),
        (RackKind::Instrument | RackKind::Drum, 0..=2 | 5..=18) => child_instrument(kind),
        _ => Err(INVALID),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_count(e: *const NotaEngine, t: i32, host: i32) -> i32 {
    read(e, t, host, 0, |rack| i32::try_from(rack.chains.len()).ok())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_add_chain(e: *mut NotaEngine, t: i32, host: i32, kind: i32) -> i32 {
    access(e, -1, -1, |engine| {
        let append = |engine: &mut crate::state::Engine| {
            edit_rack(engine, t, host, true, |rack| {
                if rack.chains.len() >= chain_limit(rack.kind) {
                    return Err(INVALID);
                }
                let instrument = chain_instrument(rack, host, kind)?;
                let pos = rack.chains.len() as i32;
                rack.chains.push(Chain {
                    instrument,
                    ..Chain::default()
                });
                Ok(pos)
            })
        };
        let address = crate::rack::Address::from_host(host);
        if let (
            Some(track),
            Ok(address @ (crate::rack::Address::Instrument | crate::rack::Address::Pad(_))),
        ) = (engine.track_index(t), address)
        {
            let outer = match address {
                crate::rack::Address::Pad(index) => Some(index),
                _ => None,
            };
            engine.edit_retaining_insert(
                ndms_engine::EffectId {
                    node: ndms_engine::NodeId::Track(track),
                    slot: None,
                },
                ndms_engine::InsertContinuation::AppendInstrumentChain { outer },
                append,
            )
        } else {
            append(engine)
        }
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_remove_chain(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        crate::rack::edit_rack_with_routing(
            engine,
            t,
            host,
            |rack, manifest, owner| {
                let count = rack.chains.len();
                let pos = index(chain)?;
                if pos >= count {
                    return Err(INVALID);
                }
                links::remap_chains(manifest, owner, host, &removal_map(count, pos)?)
                    .map_err(|_| INVALID)?;
                rack.chains.remove(pos);
                rack.mappings.retain_mut(|mapping| {
                    if mapping.chain > chain {
                        mapping.chain -= 1;
                        true
                    } else {
                        mapping.chain != chain
                    }
                });
                Ok(1)
            },
            |ids, _| {
                ids.edit(
                    List::Chains { track: t, host },
                    Edit::Remove(chain as usize),
                );
            },
        )
        .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_duplicate_chain(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        crate::rack::edit_rack_with_routing(
            engine,
            t,
            host,
            |rack, manifest, owner| {
                let pos = index(chain)?;
                let count = rack.chains.len();
                let copy = rack.duplicate_chain(pos).map_err(|_| INVALID)?;
                links::duplicate_chain(manifest, owner, host, pos, count).map_err(|_| INVALID)?;
                Ok(copy as i32)
            },
            |ids, result| {
                ids.edit(
                    List::Chains { track: t, host },
                    Edit::Insert(*result as usize),
                );
            },
        )
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_checkpoint(e: *mut NotaEngine, t: i32, host: i32) -> i32 {
    access(e, 0, 0, |engine| {
        if read_rack(engine, t, host).is_err() {
            return 0;
        }
        i32::from(engine.checkpoint_track(t).is_ok())
    })
}

macro_rules! chain_control {
    ($getter:ident, $setter:ident, $field:ident, $abi:ty, $default:expr, $checkpoint:expr, $read:expr, $write:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $getter(e: *const NotaEngine, t: i32, host: i32, chain: i32) -> $abi {
            read(e, t, host, $default, |rack| {
                at(&rack.chains, chain).map(|c| ($read)(c.$field))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $setter(e: *mut NotaEngine, t: i32, host: i32, chain: i32, value: $abi) {
            edit(e, t, host, $checkpoint, (), |rack| {
                at_mut(&mut rack.chains, chain)?.$field = ($write)(value)?;
                Ok(())
            });
        }
    };
}

macro_rules! rack_control {
    ($getter:ident, $setter:ident, $field:ident, $abi:ty, $default:expr, $read:expr, $write:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $getter(e: *const NotaEngine, t: i32, host: i32) -> $abi {
            read(e, t, host, $default, |rack| Some(($read)(rack.$field)))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $setter(e: *mut NotaEngine, t: i32, host: i32, value: $abi) {
            edit(e, t, host, false, (), |rack| {
                rack.$field = ($write)(value)?;
                Ok(())
            });
        }
    };
}

chain_control!(
    nota_rackdev_chain_trigger_note,
    nota_rackdev_set_chain_trigger_note,
    trigger,
    i32,
    -1,
    true,
    |v| v,
    Ok
);
chain_control!(
    nota_rackdev_chain_gain,
    nota_rackdev_set_chain_gain,
    gain,
    f32,
    1.,
    false,
    |v| v,
    finite
);
chain_control!(
    nota_rackdev_chain_pan,
    nota_rackdev_set_chain_pan,
    pan,
    f32,
    0.,
    false,
    |v| v,
    |v| finite(v).map(|v| v.clamp(-1., 1.))
);
chain_control!(
    nota_rackdev_chain_mute,
    nota_rackdev_set_chain_mute,
    mute,
    i32,
    0,
    false,
    i32::from,
    |v| Ok(v != 0)
);
chain_control!(
    nota_rackdev_chain_solo,
    nota_rackdev_set_chain_solo,
    solo,
    i32,
    0,
    false,
    i32::from,
    |v| Ok(v != 0)
);
chain_control!(
    nota_rackdev_chain_choke,
    nota_rackdev_set_chain_choke,
    choke_group,
    i32,
    0,
    false,
    |v| v,
    |v: i32| Ok(v.clamp(0, 8))
);
chain_control!(
    nota_rackdev_chain_tune,
    nota_rackdev_set_chain_tune,
    tune,
    i32,
    0,
    false,
    |v| v,
    |v: i32| Ok(v.clamp(-48, 48))
);
chain_control!(
    nota_rackdev_chain_decay,
    nota_rackdev_set_chain_decay,
    decay,
    f32,
    1.,
    false,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 1.))
);

rack_control!(
    nota_rackdev_volume,
    nota_rackdev_set_volume,
    volume,
    f32,
    1.,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 4.))
);
rack_control!(
    nota_rackdev_mode,
    nota_rackdev_set_mode,
    mode,
    i32,
    0,
    |v| v,
    |v: i32| Ok(v.clamp(0, 2))
);
rack_control!(
    nota_rackdev_drywet,
    nota_rackdev_set_drywet,
    dry_wet,
    f32,
    1.,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 1.))
);
rack_control!(
    nota_rackdev_pdc,
    nota_rackdev_set_pdc,
    pdc,
    i32,
    0,
    i32::from,
    |v| Ok(v != 0)
);
rack_control!(
    nota_rackdev_chain_select,
    nota_rackdev_set_chain_select,
    selector,
    f32,
    0.5,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 1.))
);
rack_control!(
    nota_rackdev_sel_follow,
    nota_rackdev_set_sel_follow,
    selector_follow,
    i32,
    0,
    i32::from,
    |v| Ok(v != 0)
);
rack_control!(
    nota_rackdev_swing,
    nota_rackdev_set_swing,
    swing,
    f32,
    0.,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 1.))
);
rack_control!(
    nota_rackdev_humanize,
    nota_rackdev_set_humanize,
    humanize,
    f32,
    0.,
    |v| v,
    |v| finite(v).map(|v| v.clamp(0., 1.))
);

/// # Safety
/// Each non-null aligned output points to writable storage for one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_zone(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    lo: *mut i32,
    hi: *mut i32,
) {
    let [low, high] = read(e, t, host, [0, 127], |rack| {
        Some(at(&rack.chains, chain)?.velocity)
    });
    unsafe {
        optional_write(lo, low);
        optional_write(hi, high);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_chain_zone(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    lo: i32,
    hi: i32,
) {
    edit(e, t, host, true, (), |rack| {
        let c = at_mut(&mut rack.chains, chain)?;
        let hi = hi.clamp(0, 127);
        c.key = [0, 127];
        c.velocity = [lo.clamp(0, hi), hi];
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> *const c_char {
    read(e, t, host, c"".as_ptr(), |rack| {
        Some(string_pointer(&at(&rack.chains, chain)?.name))
    })
}

/// # Safety
/// A non-null name points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_set_chain_name(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    name: *const c_char,
) {
    edit(e, t, host, true, (), |rack| {
        at_mut(&mut rack.chains, chain)?.name = unsafe { text_or_empty(name)? }.to_owned();
        Ok(())
    });
}

fn apply_mapping_macro(rack: &mut RackState, macro_index: i32) -> Result<()> {
    let index = index(macro_index)?;
    let value = *rack.macro_values.get(index).ok_or(INVALID)?;
    rack.apply_macro(index, value).map_err(|_| INVALID)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_macro_get(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    index: i32,
) -> f32 {
    read(e, t, host, 0., |rack| {
        at(&rack.macro_values, index).copied()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_macro_set(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    index: i32,
    value: f32,
) {
    access(e, (), (), |engine| {
        let _ = edit_rack_with_manifest(engine, t, host, false, |rack, manifest, owner| {
            let index = usize::try_from(index).map_err(|_| INVALID)?;
            rack.apply_macro(index, finite(value)?)
                .map_err(|_| INVALID)?;
            let value = *rack.macro_values.get(index).ok_or(INVALID)?;
            links::CvTarget::rack_macro(host).set_base(manifest, owner, index, value);
            Ok(())
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_macro_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    index: i32,
) -> *const c_char {
    read(e, t, host, c"".as_ptr(), |rack| {
        let name = at(&rack.macro_names, index)?;
        Some(if name.is_empty() {
            string_pointer(&format!("Macro {}", index + 1))
        } else {
            string_pointer(name)
        })
    })
}

/// # Safety
/// A non-null name points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_set_macro_name(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    index: i32,
    name: *const c_char,
) {
    edit(e, t, host, true, (), |rack| {
        *at_mut(&mut rack.macro_names, index)? = unsafe { text_or_empty(name)? }.to_owned();
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_mapping_count(e: *const NotaEngine, t: i32, host: i32) -> i32 {
    read(e, t, host, 0, |rack| {
        i32::try_from(rack.mappings.len()).ok()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_add_macro_mapping(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    macro_index: i32,
    chain: i32,
    device_index: i32,
    parameter: i32,
    min: f32,
    max: f32,
) -> i32 {
    let chain = if device_index == -3 { -1 } else { chain };
    let mapping = MacroMapping {
        macro_index,
        chain,
        device: device_index,
        parameter,
        min,
        max,
        curve: 0,
    };
    let apply = |rack: &mut RackState| {
        if at(&rack.macro_values, macro_index).is_none() || !(max - min).is_finite() {
            return Err(INVALID);
        }
        match device_index {
            -3 if parameter == 0 => {}
            -2 if (0..=3).contains(&parameter) && at(&rack.chains, chain).is_some() => {}
            _ => {
                let c = at(&rack.chains, chain).ok_or(INVALID)?;
                if !device::valid_mapping(c, device_index, parameter) {
                    return Err(INVALID);
                }
            }
        }
        let target = rack
            .mappings
            .iter()
            .position(|m| (m.chain, m.device, m.parameter) == (chain, device_index, parameter));
        let at = if let Some(i) = target {
            rack.mappings[i].macro_index = macro_index;
            i
        } else {
            if rack.mappings.len() >= 8192 {
                return Err(INVALID);
            }
            rack.mappings.push(mapping);
            rack.mappings.len() - 1
        };
        apply_mapping_macro(rack, macro_index)?;
        Ok(at as i32)
    };
    access(e, -1, -1, |engine| {
        if crate::automation::cv::invalid_cv_mapping(engine, t, host, mapping) {
            return -1;
        }
        edit_rack(engine, t, host, true, apply).unwrap_or(-1)
    })
}

/// # Safety
/// Each non-null aligned output points to writable storage for one field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_mapping_info(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    index: i32,
    macro_index: *mut i32,
    chain: *mut i32,
    device_index: *mut i32,
    parameter: *mut i32,
    min: *mut f32,
    max: *mut f32,
) -> i32 {
    let Some(m) = read(e, t, host, None, |rack| {
        Some(at(&rack.mappings, index).copied())
    }) else {
        return 0;
    };
    unsafe {
        optional_write(macro_index, m.macro_index);
        optional_write(chain, m.chain);
        optional_write(device_index, m.device);
        optional_write(parameter, m.parameter);
        optional_write(min, m.min);
        optional_write(max, m.max);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_mapping_range(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    index: i32,
    min: f32,
    max: f32,
) -> i32 {
    edit(e, t, host, true, 0, |rack| {
        if !(max - min).is_finite() {
            return Err(INVALID);
        }
        let m = at_mut(&mut rack.mappings, index)?;
        (m.min, m.max) = (min, max);
        let macro_index = m.macro_index;
        apply_mapping_macro(rack, macro_index)?;
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_mapping_curve(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    index: i32,
) -> i32 {
    read(e, t, host, 0, |rack| Some(at(&rack.mappings, index)?.curve))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_mapping_curve(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    index: i32,
    curve: i32,
) -> i32 {
    edit(e, t, host, true, 0, |rack| {
        let mapping = at_mut(&mut rack.mappings, index)?;
        mapping.curve = curve.clamp(0, 3);
        let macro_index = mapping.macro_index;
        apply_mapping_macro(rack, macro_index)?;
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_remove_mapping(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    position: i32,
) -> i32 {
    edit(e, t, host, true, 0, |rack| {
        let pos = index(position)?;
        if pos >= rack.mappings.len() {
            return Err(INVALID);
        }
        rack.mappings.remove(pos);
        Ok(1)
    })
}

unsafe fn optional_write<T>(out: *mut T, value: T) {
    if !out.is_null() && out.is_aligned() {
        unsafe { ptr::write(out, value) }
    }
}

const MAX_STATE: usize = ndms_project::MAX_RACK_STATE_BYTES;

unsafe fn input_bytes<'a>(data: *const u8, size: i32) -> Result<&'a [u8]> {
    let size = index(size)?;
    match size {
        0 => Ok(&[]),
        _ if data.is_null() || size > MAX_STATE => Err(INVALID),
        _ => Ok(unsafe { slice::from_raw_parts(data, size) }),
    }
}

unsafe fn write_bytes(bytes: &[u8], out: *mut u8, capacity: i32, allow_partial: bool) -> i32 {
    let Ok(size) = i32::try_from(bytes.len()) else {
        return 0;
    };
    if !out.is_null() && capacity > 0 && (allow_partial || capacity >= size) {
        let count = size.min(capacity) as usize;
        if count != 0 {
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, count) };
        }
    }
    size
}
