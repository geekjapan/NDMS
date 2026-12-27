// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::rack::{effect_name, effect_parameters, instrument_param_count, set_effect_param};
use crate::tracks::identity::{Edit, List, with_edit};
use ndms_effects::{Effect, ParameterInfo};
use ndms_racks::links::LinkOwner;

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
        with_edit(
            engine,
            |engine| {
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
            },
            |ids, _| {
                ids.edit(
                    List::Children {
                        track: t,
                        host,
                        chain,
                        midi: false,
                    },
                    Edit::Remove(slot as usize),
                );
            },
        )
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
        crate::rack::edit_rack_with_routing(
            engine,
            t,
            host,
            |rack, manifest, owner| {
                let chain = index(chain)?;
                let map = rack
                    .move_child(chain, false, index(from)?, index(to)?)
                    .map_err(|_| INVALID)?;
                links::remap_children(manifest, owner, host, chain, false, &map)
                    .map_err(|_| INVALID)?;
                Ok(to as usize)
            },
            |ids, result| {
                ids.edit(
                    List::Children {
                        track: t,
                        host,
                        chain,
                        midi: false,
                    },
                    Edit::Move(from as usize, *result),
                );
            },
        )
        .map_or(0, |_| 1)
    })
}

fn duplicate(e: *mut NotaEngine, t: i32, host: i32, chain: i32, slot: i32, midi: bool) -> i32 {
    access(e, -1, -1, |engine| {
        with_edit(
            engine,
            |engine| {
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
            },
            |ids, result| {
                ids.edit(
                    List::Children {
                        track: t,
                        host,
                        chain,
                        midi,
                    },
                    Edit::Insert(*result as usize),
                );
            },
        )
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
    access(e, 0., 0., |engine| {
        let current = (|| {
            let node = if t == crate::state::MASTER_TRACK_ID {
                ndms_engine::NodeId::Master
            } else {
                ndms_engine::NodeId::Track(engine.track_index(t)?)
            };
            use crate::rack::Address;
            let path = (index(chain).ok()?, index(slot).ok()?);
            let parameter = u32::try_from(param).ok()?;
            let renderer = engine.cached_renderer()?;
            let slot = match Address::from_host(host).ok()? {
                Address::Audio(slot) => Some(slot),
                Address::Instrument => None,
                Address::Midi(_) => return None,
                Address::Pad(outer) => {
                    let ndms_engine::NodeId::Track(track) = node else {
                        return None;
                    };
                    return renderer
                        .cv_instrument_audio_parameter(track, outer, path.0, path.1, parameter);
                }
            };
            let insert = ndms_engine::EffectId { node, slot };
            renderer
                .applied_midi_cc_parameter(insert, Some(path), parameter)
                .or_else(|| renderer.cv_audio_parameter(insert, Some(path), parameter))
                .or_else(|| renderer.applied_rack_parameter(insert, path, parameter))
        })();
        current
            .or_else(|| {
                let rack = read_rack(engine, t, host).ok()?;
                let child = child(&rack, chain, slot)?;
                let p = index(param).ok()?;
                let meta = effect_parameters(child).get(p)?;
                let value = child
                    .params
                    .get(p)
                    .copied()
                    .unwrap_or_else(|| param_default(child.kind, child.params.len(), p, *meta));
                Some(crate::devices::audio_control_value(
                    child.kind as u32,
                    p,
                    value,
                ))
            })
            .unwrap_or(0.)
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
    access(e, (), (), |engine| {
        let _ = edit_rack_with_manifest(engine, t, host, false, |rack, manifest, owner| {
            let child = child_mut(rack, chain, slot)?;
            set_effect_param(child, param, value)?;
            let node = match owner {
                LinkOwner::Track(index) => crate::devices::Node::Track(index),
                LinkOwner::Master => crate::devices::Node::Master,
            };
            crate::automation::cv::update_addressed_audio_base(
                manifest,
                node,
                host,
                Some((chain, slot)),
                param,
                child.params[param as usize],
            );
            Ok(())
        });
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
    access(e, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            use crate::plugin_host::rack_editor::{Target, capture_leaf};
            capture_leaf(
                engine,
                Target {
                    track: t,
                    host,
                    chain,
                    slot: Some(slot),
                },
            );
        }
        let Ok(rack) = read_rack(engine, t, host) else {
            return 0;
        };
        child(&rack, chain, slot)
            .and_then(|child| child.payload.bytes())
            .map_or(0, |bytes| unsafe {
                write_bytes(bytes, out, capacity, true)
            })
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
    access(e, NotaResult::InvalidArg, NotaResult::Unknown, |engine| {
        if let Some(result) = super::plugin::restore(
            engine,
            super::plugin::Address {
                track: t,
                host,
                chain,
                slot,
            },
            bytes,
        ) {
            return result.map_or_else(|error| error, |()| NotaResult::Ok);
        }
        crate::rack::edit_rack(engine, t, host, true, |r| {
            let child = child_mut(r, chain, slot)?;
            let dto = json!({"builtinKind": child.kind, "params": child.params});
            Effect::prepare_with_state(&dto, Some(bytes), 48_000, 128)
                .map_err(|_| NotaResult::Unknown)?;
            child.payload = Payload::Bytes(bytes.to_vec());
            Ok(NotaResult::Ok)
        })
        .unwrap_or(NotaResult::Unknown)
    })
}

/// # Safety
/// A non-null path points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_load_file(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    path: *const c_char,
) -> NotaResult {
    if e.is_null() || path.is_null() {
        return NotaResult::InvalidArg;
    }
    let Ok(path) = (unsafe { text_or_empty(path) }) else {
        return NotaResult::InvalidArg;
    };
    access(e, NotaResult::InvalidArg, NotaResult::Unknown, |engine| {
        let rate = engine.sample_rate();
        edit_rack(engine, t, host, false, |rack| {
            let child = child_mut(rack, chain, slot)?;
            if child.kind != 20 {
                return Err(INVALID);
            }
            let bytes = crate::instruments::rhythm::source_chamber_ir(std::path::Path::new(path))?;
            set_effect_param(child, 6, 1.0)?;
            let dto = json!({"builtinKind": child.kind, "params": child.params});
            Effect::prepare_with_state(&dto, Some(&bytes), rate, 128).map_err(|_| INVALID)?;
            child.payload = Payload::Bytes(bytes);
            Ok(NotaResult::Ok)
        })
        .unwrap_or(NotaResult::Unknown)
    })
}

fn inspect_device(
    engine: &crate::state::Engine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> Option<Effect> {
    let rack = read_rack(engine, t, host).ok()?;
    let child = child(&rack, chain, slot)?;
    let dto = json!({"builtinKind": child.kind, "params": child.params});
    let bytes = child.payload.bytes()?;
    let bytes = (!bytes.is_empty()).then_some(bytes);
    Effect::prepare_with_state(&dto, bytes, engine.sample_rate(), 128).ok()
}

/// # Safety
/// A non-null output points to cap aligned writable floats when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_layer_wave(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    layer: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || !(1..=1_048_576).contains(&cap) {
        return 0;
    }
    let (Ok(chain_index), Ok(slot_index)) = (index(chain), index(slot)) else {
        return 0;
    };
    access(e, 0, 0, |engine| {
        let mut output = Vec::new();
        if output.try_reserve_exact(cap as usize).is_err() {
            return 0;
        }
        output.resize(cap as usize, 0.0);
        let live = crate::rack::observation::readback(engine, t, host)
            .and_then(|rack| rack.effect(chain_index, slot_index))
            .map_or(0, |effect| effect.read_layer_wave(layer, &mut output));
        let count = if live == 0 {
            inspect_device(engine, t, host, chain, slot)
                .map_or(0, |effect| effect.read_layer_wave(layer, &mut output))
        } else {
            live
        };
        unsafe { ptr::copy_nonoverlapping(output.as_ptr(), out, count) };
        count as i32
    })
}

/// # Safety
/// A non-null output points to cap writable bytes when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_text(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    id: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        let observer = crate::rack::observation::readback(engine, t, host)
            .and_then(|rack| rack.effect(chain.try_into().ok()?, slot.try_into().ok()?));
        let text = inspect_device(engine, t, host, chain, slot)
            .and_then(|effect| effect.device_text_observed(id, observer))
            .unwrap_or_default();
        if !out.is_null() && cap > 0 {
            let count = text.len().min(cap as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), count);
                out.add(count).write(0);
            }
        }
        i32::try_from(text.len()).unwrap_or(0)
    })
}
