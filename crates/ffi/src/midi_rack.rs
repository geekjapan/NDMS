// SPDX-License-Identifier: AGPL-3.0-only
// Rack ABI adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};

use ndms_midi_effects::{MidiEffectKind, Parameter};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState, links};
use serde_json::{Value, json};

use crate::rack::{edit_rack, edit_rack_with_manifest, read_rack};
use crate::state::Engine;
use crate::tracks::identity::{Edit, List, RoutingIdentities, with_edit};
use crate::{NotaEngine, NotaResult, access, guarded};

const MIDI_BASE: i32 = -1000;
const MAX_CHAINS: usize = 16;
const NESTED_BASE: i32 = -100_000;
const INVALID: NotaResult = NotaResult::InvalidArg;

pub(crate) fn midi_rack_row(
    document: &ProjectDocument,
) -> Result<(ProjectDocument, Value), NotaResult> {
    let mut state = RackState::empty(RackKind::Midi);
    state.chains.push(Chain::default());
    let bytes = state.encode().map_err(|_| INVALID)?;
    let (document, reference) = document.with_plugin_state(&bytes).map_err(|_| INVALID)?;
    let row =
        json!({"kind": 6, "params": state.macro_values, "bypassed": false, "state": reference});
    Ok((document, row))
}

pub(crate) fn validate_midi_rack_state(bytes: &[u8]) -> Result<(), NotaResult> {
    RackState::decode(RackKind::Midi, bytes)
        .map(|_| ())
        .map_err(|_| INVALID)
}

pub(crate) fn midi_host(index: i32) -> Option<i32> {
    (0..MIDI_BASE - NESTED_BASE)
        .contains(&index)
        .then(|| MIDI_BASE - index)
}

pub(crate) fn rack_macro_get(engine: &Engine, track: i32, index: i32, param: i32) -> Option<f32> {
    let state = read_rack(engine, track, midi_host(index)?).ok()?;
    state.macro_values.get(param as usize).copied()
}

pub(crate) fn rack_macro_set(
    engine: &mut Engine,
    track: i32,
    index: i32,
    param: i32,
    value: f32,
) -> Result<(), NotaResult> {
    let host = midi_host(index).ok_or(INVALID)?;
    edit_rack_with_manifest(engine, track, host, false, |rack, manifest, owner| {
        let value = bounded(value, 0.0, 1.0)?;
        *rack.macro_values.get_mut(param as usize).ok_or(INVALID)? = value;
        rack.apply_initial_macros().map_err(|_| INVALID)?;
        links::CvTarget::Midi(index as usize).set_base(manifest, owner, param as usize, value);
        Ok(())
    })
}

fn read<T: Copy>(
    engine: *const NotaEngine,
    track: i32,
    host: Option<i32>,
    default: T,
    read: impl FnOnce(&RackState) -> Option<T>,
) -> T {
    access(engine, default, default, |engine| {
        host.and_then(|host| read_rack(engine, track, host).ok())
            .and_then(|rack| read(&rack))
            .unwrap_or(default)
    })
}

fn edit<T: Copy>(
    engine: *mut NotaEngine,
    track: i32,
    host: Option<i32>,
    default: T,
    checkpoint: bool,
    change: impl FnOnce(&mut RackState) -> Result<T, NotaResult>,
) -> T {
    let Some(host) = host else {
        return default;
    };
    access(engine, default, default, |engine| {
        edit_rack(engine, track, host, checkpoint, change).unwrap_or(default)
    })
}

fn edit_metadata<T: Copy>(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    (invalid, unchanged): (T, T),
    is_unchanged: impl FnOnce(&RackState) -> Option<bool>,
    change: impl FnOnce(&mut RackState) -> Result<T, NotaResult>,
) -> T {
    access(handle, invalid, invalid, |engine| {
        let Some(host) = midi_host(index) else {
            return invalid;
        };
        let Ok(rack) = read_rack(engine, track, host) else {
            return invalid;
        };
        match is_unchanged(&rack) {
            None => invalid,
            Some(true) => unchanged,
            Some(false) => edit_rack(engine, track, host, true, change).unwrap_or(invalid),
        }
    })
}

fn edit_links<T: Copy>(
    engine: *mut NotaEngine,
    track: i32,
    host: Option<i32>,
    default: T,
    change: impl FnOnce(&mut RackState, &mut Value, links::LinkOwner, i32) -> Result<T, NotaResult>,
    adjust: impl FnOnce(&mut RoutingIdentities, i32, &T),
) -> T {
    edit_links_then(engine, track, host, default, change, adjust, |_, _| {})
}

fn edit_links_then<T: Copy>(
    engine: *mut NotaEngine,
    track: i32,
    host: Option<i32>,
    default: T,
    change: impl FnOnce(&mut RackState, &mut Value, links::LinkOwner, i32) -> Result<T, NotaResult>,
    adjust: impl FnOnce(&mut RoutingIdentities, i32, &T),
    after: impl FnOnce(&mut crate::state::Engine, i32),
) -> T {
    let Some(host) = host else {
        return default;
    };
    access(engine, default, default, |engine| {
        let result = with_edit(
            engine,
            |engine| {
                edit_rack_with_manifest(engine, track, host, true, |rack, manifest, owner| {
                    change(rack, manifest, owner, host)
                })
            },
            |ids, result| adjust(ids, host, result),
        )
        .inspect(|_| after(engine, host));
        result.unwrap_or(default)
    })
}

fn bounded(value: f32, lo: f32, hi: f32) -> Result<f32, NotaResult> {
    value
        .is_finite()
        .then(|| value.clamp(lo, hi))
        .ok_or(INVALID)
}

fn chain(rack: &RackState, index: i32) -> Option<&Chain> {
    rack.chains.get(index as usize)
}

fn chain_mut(rack: &mut RackState, index: i32) -> Result<&mut Chain, NotaResult> {
    rack.chains.get_mut(index as usize).ok_or(INVALID)
}

fn child(rack: &RackState, chain_index: i32, index: i32) -> Option<&Child> {
    chain(rack, chain_index)?.midi.get(index as usize)
}

fn kind(value: i32) -> Option<MidiEffectKind> {
    MidiEffectKind::ALL.get(value as usize).copied()
}

fn param(child: &Child, index: i32) -> Option<Parameter> {
    kind(child.kind)?.param(index as usize)
}

fn child_param_set(child: &mut Child, index: i32, value: f32) -> Result<(), NotaResult> {
    let kind = kind(child.kind).ok_or(INVALID)?;
    let spec = kind.param(index as usize).ok_or(INVALID)?;
    let value = bounded(value, spec.min, spec.max)?;
    while child.params.len() <= index as usize {
        child
            .params
            .push(kind.param(child.params.len()).ok_or(INVALID)?.default);
    }
    child.params[index as usize] = value;
    Ok(())
}

fn name(kind: i32) -> Option<&'static str> {
    [
        "Nota Arp",
        "Nota Chord",
        "Nota Scale",
        "Nota Length",
        "Nota Velocity",
        "Nota Random",
    ]
    .get(kind as usize)
    .copied()
}

thread_local! {
    static RETURN_STRING: RefCell<CString> = RefCell::new(CString::default());
}

fn string(text: &str) -> *const c_char {
    RETURN_STRING.with(|slot| {
        let parsed = CString::new(text).unwrap_or_default();
        let pointer = parsed.as_ptr();
        *slot.borrow_mut() = parsed;
        pointer
    })
}

fn empty_string() -> *const c_char {
    c"".as_ptr()
}

fn removal_map(count: usize, removed: usize) -> Vec<Option<usize>> {
    (0..count)
        .map(|index| (index != removed).then(|| index - usize::from(index > removed)))
        .collect()
}

macro_rules! child_abi {
    (
        $count:ident, $add:ident, $remove:ident, $move:ident, $kind:ident, $name:ident,
        $param_count:ident, $param_name:ident, $param_min:ident, $param_max:ident,
        $param_get:ident, $param_set:ident, $set_bypass:ident, $bypass:ident,
        ($($midi:ident)?), $resolve:expr
    ) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $count(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32) -> i32 {
            read(engine, track, $resolve, 0, |rack| Some(chain(rack, c)?.midi.len() as i32))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $add(engine: *mut NotaEngine, track: i32, $($midi: i32,)? c: i32, midi_kind: i32) -> i32 {
            if kind(midi_kind).is_none() {
                return -1;
            }
            edit(engine, track, $resolve, -1, true, |rack| {
                if !(0..MAX_CHAINS as i32).contains(&c) || rack.kind == RackKind::Drum {
                    return Err(INVALID);
                }
                let children = &mut chain_mut(rack, c)?.midi;
                let index = i32::try_from(children.len()).map_err(|_| INVALID)?;
                children.push(Child { kind: midi_kind, ..Child::default() });
                Ok(index)
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $remove(engine: *mut NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32) -> i32 {
            edit_links_then(engine, track, $resolve, 0, |rack, manifest, owner, host| {
                let children = &mut chain_mut(rack, c)?.midi;
                let index = usize::try_from(index).map_err(|_| INVALID)?;
                if index >= children.len() {
                    return Err(INVALID);
                }
                let remap = removal_map(children.len(), index);
                children.remove(index);
                rack.mappings.retain_mut(|mapping| {
                    if mapping.chain != c || mapping.device > MIDI_BASE {
                        return true;
                    }
                    let slot = (i64::from(MIDI_BASE) - i64::from(mapping.device)) as usize;
                    match remap.get(slot) {
                        Some(Some(new)) => mapping.device = MIDI_BASE - *new as i32,
                        Some(None) => return false,
                        None => {}
                    }
                    true
                });
                links::remap_children(manifest, owner, host, c as usize, true, &remap)
                    .map_err(|_| INVALID)?;
                Ok(1)
            }, |ids, host, _| { ids.edit(List::Children{track,host,chain:c,midi:true}, Edit::Remove(index as usize)); }, |engine, host| {
                if host == -1
                    && read_rack(engine, track, host).ok().is_some_and(|rack| chain(&rack, c).is_some_and(|chain| chain.midi.is_empty()))
                    && let Some(id) = engine.routing_identities.query(track, host, c, 3, -1)
                {
                    engine.live_midi.exclude_rack_replay(track, id);
                }
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $move(engine: *mut NotaEngine, track: i32, $($midi: i32,)? c: i32, from: i32, to: i32) -> i32 {
            i32::from(edit_links(engine, track, $resolve, -1, |rack, manifest, owner, host| {
                let len = chain(rack, c).ok_or(INVALID)?.midi.len();
                if from as usize >= len {
                    return Err(INVALID);
                }
                let to = to.clamp(0, len as i32 - 1) as usize;
                let remap = rack.move_child(c as usize, true, from as usize, to)
                    .map_err(|_| INVALID)?;
                links::remap_children(manifest, owner, host, c as usize, true, &remap)
                    .map_err(|_| INVALID)?;
                Ok(to as i32)
            }, |ids, host, result| { ids.edit(List::Children{track,host,chain:c,midi:true}, Edit::Move(from as usize,*result as usize)); }) >= 0)
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $kind(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32) -> i32 {
            read(engine, track, $resolve, -1, |rack| Some(child(rack, c, index)?.kind))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $name(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32) -> *const c_char {
            read(engine, track, $resolve, empty_string(), |rack| {
                Some(string(name(child(rack, c, index)?.kind)?))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_count(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32) -> i32 {
            read(engine, track, $resolve, 0, |rack| Some(kind(child(rack, c, index)?.kind)?.param_count() as i32))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_name(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, p: i32) -> *const c_char {
            read(engine, track, $resolve, empty_string(), |rack| {
                Some(string(&param(child(rack, c, index)?, p)?.name))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_min(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, p: i32) -> f32 {
            read(engine, track, $resolve, 0.0, |rack| Some(param(child(rack, c, index)?, p)?.min))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_max(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, p: i32) -> f32 {
            read(engine, track, $resolve, 1.0, |rack| Some(param(child(rack, c, index)?, p)?.max))
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_get(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, p: i32) -> f32 {
            read(engine, track, $resolve, 0.0, |rack| {
                let child = child(rack, c, index)?;
                let spec = param(child, p)?;
                Some(child.params.get(p as usize).copied().unwrap_or(spec.default))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $param_set(engine: *mut NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, p: i32, value: f32) {
            let Some(host) = $resolve else { return };
            access(engine, (), (), |engine| {
                let _ = edit_rack_with_manifest(engine, track, host, false, |rack, manifest, owner| {
                    let child = chain_mut(rack, c)?.midi.get_mut(index as usize).ok_or(INVALID)?;
                    child_param_set(child, p, value)?;
                    links::CvTarget::Child { host, chain: c as usize, slot: MIDI_BASE - index }
                        .set_base(manifest, owner, p as usize, child.params[p as usize]);
                    Ok(())
                });
            });
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $set_bypass(engine: *mut NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32, value: i32) {
            edit(engine, track, $resolve, (), false, |rack| {
                chain_mut(rack, c)?.midi.get_mut(index as usize).ok_or(INVALID)?.bypassed = value != 0;
                Ok(())
            });
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $bypass(engine: *const NotaEngine, track: i32, $($midi: i32,)? c: i32, index: i32) -> i32 {
            read(engine, track, $resolve, 0, |rack| Some(i32::from(child(rack, c, index)?.bypassed)))
        }
    };
}

child_abi!(
    nota_rack_chain_midi_count,
    nota_rack_chain_midi_add,
    nota_rack_chain_midi_remove,
    nota_rack_chain_midi_move,
    nota_rack_chain_midi_kind,
    nota_rack_chain_midi_name,
    nota_rack_chain_midi_param_count,
    nota_rack_chain_midi_param_name,
    nota_rack_chain_midi_param_min,
    nota_rack_chain_midi_param_max,
    nota_rack_chain_midi_param_get,
    nota_rack_chain_midi_param_set,
    nota_rack_chain_midi_set_bypassed,
    nota_rack_chain_midi_bypassed,
    (),
    Some(-1)
);

child_abi!(
    nota_midirack_chain_device_count,
    nota_midirack_chain_device_add,
    nota_midirack_chain_device_remove,
    nota_midirack_chain_device_move,
    nota_midirack_chain_device_kind,
    nota_midirack_chain_device_name,
    nota_midirack_chain_device_param_count,
    nota_midirack_chain_device_param_name,
    nota_midirack_chain_device_param_min,
    nota_midirack_chain_device_param_max,
    nota_midirack_chain_device_param_get,
    nota_midirack_chain_device_param_set,
    nota_midirack_chain_device_set_bypassed,
    nota_midirack_chain_device_bypassed,
    (mi),
    midi_host(mi)
);

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_count(e: *const NotaEngine, t: i32, mi: i32) -> i32 {
    read(
        e,
        t,
        midi_host(mi),
        0,
        |rack| Some(rack.chains.len() as i32),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_add_chain(e: *mut NotaEngine, t: i32, mi: i32) -> i32 {
    edit(e, t, midi_host(mi), -1, true, |rack| {
        let index = rack.chains.len();
        if index >= MAX_CHAINS {
            return Err(INVALID);
        }
        rack.chains.push(Chain::default());
        Ok(index as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_remove_chain(e: *mut NotaEngine, t: i32, mi: i32, c: i32) -> i32 {
    edit_links(
        e,
        t,
        midi_host(mi),
        0,
        |rack, manifest, owner, host| {
            let index = c as usize;
            if rack.chains.len() < 2 || index >= rack.chains.len() {
                return Err(INVALID);
            }
            let remap = removal_map(rack.chains.len(), index);
            rack.chains.remove(index);
            rack.mappings.retain_mut(|mapping| {
                if mapping.chain > c {
                    mapping.chain -= 1;
                    true
                } else {
                    mapping.chain != c
                }
            });
            links::remap_chains(manifest, owner, host, &remap).map_err(|_| INVALID)?;
            Ok(1)
        },
        |ids, host, _| {
            ids.edit(List::Chains { track: t, host }, Edit::Remove(c as usize));
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_duplicate_chain(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
) -> i32 {
    edit_links(
        e,
        t,
        midi_host(mi),
        -1,
        |rack, manifest, owner, host| {
            let old_count = rack.chains.len();
            let destination = rack.duplicate_chain(c as usize).map_err(|_| INVALID)?;
            links::duplicate_chain(manifest, owner, host, c as usize, old_count)
                .map_err(|_| INVALID)?;
            Ok(destination as i32)
        },
        |ids, host, result| {
            ids.edit(
                List::Chains { track: t, host },
                Edit::Insert(*result as usize),
            );
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_checkpoint(e: *mut NotaEngine, t: i32, mi: i32) -> i32 {
    access(e, 0, 0, |engine| {
        i32::from(midi_host(mi).is_some_and(|host| {
            read_rack(engine, t, host).is_ok() && engine.checkpoint_track(t).is_ok()
        }))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_name(
    e: *const NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
) -> *const c_char {
    read(e, t, midi_host(mi), empty_string(), |rack| {
        Some(string(&chain(rack, c)?.name))
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_set_chain_name(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
    name: *const c_char,
) {
    guarded((), || {
        // SAFETY: Non-null input must satisfy the ABI string contract.
        let Some(name) = (unsafe { input_string(name) }) else {
            return;
        };
        edit_metadata(
            e,
            t,
            mi,
            ((), ()),
            |rack| Some(chain(rack, c)?.name == name),
            |rack| {
                chain_mut(rack, c)?.name = name.to_owned();
                Ok(())
            },
        );
    });
}

macro_rules! chain_control {
    ($get:ident, $set:ident, $field:ident, $ty:ty, $default:expr, $read:expr, $write:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $get(e: *const NotaEngine, t: i32, mi: i32, c: i32) -> $ty {
            read(e, t, midi_host(mi), $default, |rack| {
                Some(($read)(chain(rack, c)?.$field))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $set(e: *mut NotaEngine, t: i32, mi: i32, c: i32, v: $ty) {
            edit(e, t, midi_host(mi), (), false, |rack| {
                chain_mut(rack, c)?.$field = ($write)(v);
                Ok(())
            });
        }
    };
}

chain_control!(
    nota_midirack_chain_mute,
    nota_midirack_set_chain_mute,
    mute,
    i32,
    0,
    i32::from,
    |v| v != 0
);
chain_control!(
    nota_midirack_chain_solo,
    nota_midirack_set_chain_solo,
    solo,
    i32,
    0,
    i32::from,
    |v| v != 0
);
chain_control!(
    nota_midirack_chain_transpose,
    nota_midirack_set_chain_transpose,
    transpose,
    i32,
    0,
    std::convert::identity,
    |v: i32| v.clamp(-48, 48)
);
chain_control!(
    nota_midirack_chain_vel_scale,
    nota_midirack_set_chain_vel_scale,
    velocity_scale,
    f32,
    1.0,
    std::convert::identity,
    |v: f32| bounded(v, 0.0, 2.0).unwrap_or(1.0)
);

fn zone(lo: i32, hi: i32) -> [i32; 2] {
    let hi = hi.clamp(0, 127);
    [lo.clamp(0, hi), hi]
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_set_chain_zone(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
    key_lo: i32,
    key_hi: i32,
    vel_lo: i32,
    vel_hi: i32,
) {
    edit(e, t, midi_host(mi), (), false, |rack| {
        let chain = chain_mut(rack, c)?;
        chain.key = zone(key_lo, key_hi);
        chain.velocity = zone(vel_lo, vel_hi);
        Ok(())
    });
}

/// # Safety
/// Each non-null output must be writable for one aligned `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_chain_zone(
    e: *const NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
    key_lo: *mut i32,
    key_hi: *mut i32,
    velocity_lo: *mut i32,
    velocity_hi: *mut i32,
) {
    let ([kl, kh], [vl, vh]) = read(e, t, midi_host(mi), ([0, 127], [0, 127]), |rack| {
        let data = chain(rack, c)?;
        Some((data.key, data.velocity))
    });
    // SAFETY: All non-null pointers are caller-provided writable outputs.
    unsafe {
        output(key_lo, kl);
        output(key_hi, kh);
        output(velocity_lo, vl);
        output(velocity_hi, vh);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_set_chain_select(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
    lo: i32,
    hi: i32,
) {
    edit(e, t, midi_host(mi), (), false, |rack| {
        chain_mut(rack, c)?.select = zone(lo, hi);
        Ok(())
    });
}

/// # Safety
/// Each non-null output must be writable for one aligned `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_chain_select_range(
    e: *const NotaEngine,
    t: i32,
    mi: i32,
    c: i32,
    lo: *mut i32,
    hi: *mut i32,
) {
    let [first, last] = read(e, t, midi_host(mi), [0, 127], |rack| {
        Some(chain(rack, c)?.select)
    });
    // SAFETY: All non-null pointers are caller-provided writable outputs.
    unsafe {
        output(lo, first);
        output(hi, last);
    }
}

macro_rules! rack_control {
    ($get:ident, $set:ident, $field:ident, $ty:ty, $default:expr, $read:expr, $write:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $get(e: *const NotaEngine, t: i32, mi: i32) -> $ty {
            read(e, t, midi_host(mi), $default, |rack| {
                Some(($read)(rack.$field))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $set(e: *mut NotaEngine, t: i32, mi: i32, v: $ty) {
            edit(e, t, midi_host(mi), (), false, |rack| {
                rack.$field = ($write)(v)?;
                Ok(())
            });
        }
    };
}
rack_control!(
    nota_midirack_mode,
    nota_midirack_set_mode,
    mode,
    i32,
    0,
    std::convert::identity,
    |v| matches!(v, 0 | 2).then_some(v).ok_or(INVALID)
);
rack_control!(
    nota_midirack_selector,
    nota_midirack_set_selector,
    selector,
    f32,
    0.5,
    std::convert::identity,
    |v| bounded(v, 0.0, 1.0)
);
rack_control!(
    nota_midirack_merge,
    nota_midirack_set_merge,
    merge,
    i32,
    0,
    i32::from,
    |v| Ok(v != 0)
);
rack_control!(
    nota_midirack_thru,
    nota_midirack_set_thru,
    thru,
    i32,
    0,
    i32::from,
    |v| Ok(v != 0)
);

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_macro_get(e: *const NotaEngine, t: i32, mi: i32, p: i32) -> f32 {
    access(e, 0.0, 0.0, |engine| {
        rack_macro_get(engine, t, mi, p).unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_macro_set(e: *mut NotaEngine, t: i32, mi: i32, p: i32, v: f32) {
    access(e, (), (), |engine| {
        let _ = rack_macro_set(engine, t, mi, p, v);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_macro_name(
    e: *const NotaEngine,
    t: i32,
    mi: i32,
    p: i32,
) -> *const c_char {
    read(e, t, midi_host(mi), empty_string(), |rack| {
        let name = rack.macro_names.get(p as usize)?;
        if name.is_empty() {
            Some(string(&format!("Macro {}", p + 1)))
        } else {
            Some(string(name))
        }
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_set_macro_name(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    p: i32,
    name: *const c_char,
) {
    guarded((), || {
        // SAFETY: Non-null input must satisfy the ABI string contract.
        let Some(name) = (unsafe { input_string(name) }) else {
            return;
        };
        edit_metadata(
            e,
            t,
            mi,
            ((), ()),
            |rack| Some(rack.macro_names.get(p as usize)? == name),
            |rack| {
                *rack.macro_names.get_mut(p as usize).ok_or(INVALID)? = name.to_owned();
                Ok(())
            },
        );
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_add_macro_mapping(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    macro_index: i32,
    c: i32,
    device: i32,
    parameter: i32,
    lo: f32,
    hi: f32,
) -> i32 {
    edit(e, t, midi_host(mi), -1, true, |rack| {
        if rack.macro_values.get(macro_index as usize).is_none()
            || !lo.is_finite()
            || !hi.is_finite()
        {
            return Err(INVALID);
        }
        let (c, device) = if device == -3 && parameter == 0 {
            (-1, device)
        } else {
            let slot = if device >= 0 {
                device
            } else {
                MIDI_BASE.checked_sub(device).ok_or(INVALID)?
            };
            let child = child(rack, c, slot).ok_or(INVALID)?;
            param(child, parameter).ok_or(INVALID)?;
            (c, MIDI_BASE.checked_sub(slot).ok_or(INVALID)?)
        };
        let index = match rack.mappings.iter().position(|mapping| {
            (mapping.chain, mapping.device, mapping.parameter) == (c, device, parameter)
        }) {
            Some(index) => {
                rack.mappings[index].macro_index = macro_index;
                index
            }
            None => {
                let index = rack.mappings.len();
                rack.mappings.push(MacroMapping {
                    macro_index,
                    chain: c,
                    device,
                    parameter,
                    min: lo,
                    max: hi,
                    curve: 0,
                });
                index
            }
        };
        rack.apply_initial_macros().map_err(|_| INVALID)?;
        Ok(index as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_mapping_count(e: *const NotaEngine, t: i32, mi: i32) -> i32 {
    read(e, t, midi_host(mi), 0, |rack| {
        Some(rack.mappings.len() as i32)
    })
}

/// # Safety
/// Every non-null output pointer must be writable for one aligned value of its declared type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_mapping_info(
    e: *const NotaEngine,
    t: i32,
    mi: i32,
    index: i32,
    macro_index: *mut i32,
    c: *mut i32,
    device: *mut i32,
    parameter: *mut i32,
    lo: *mut f32,
    hi: *mut f32,
    curve: *mut i32,
) -> i32 {
    let Some(mapping) = read(e, t, midi_host(mi), None, |rack| {
        Some(rack.mappings.get(index as usize).copied())
    }) else {
        return 0;
    };
    let device_index = if mapping.device <= MIDI_BASE {
        MIDI_BASE.checked_sub(mapping.device).unwrap_or(-1)
    } else {
        mapping.device
    };
    // SAFETY: All non-null pointers are caller-provided writable outputs.
    unsafe {
        output(macro_index, mapping.macro_index);
        output(c, mapping.chain);
        output(device, device_index);
        output(parameter, mapping.parameter);
        output(lo, mapping.min);
        output(hi, mapping.max);
        output(curve, mapping.curve);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_remove_mapping(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    index: i32,
) -> i32 {
    edit(e, t, midi_host(mi), 0, true, |rack| {
        if index as usize >= rack.mappings.len() {
            return Err(INVALID);
        }
        rack.mappings.remove(index as usize);
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_set_mapping_range(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    index: i32,
    lo: f32,
    hi: f32,
) -> i32 {
    if !lo.is_finite() || !hi.is_finite() {
        return 0;
    }
    edit_metadata(
        e,
        t,
        mi,
        (0, 1),
        |rack| {
            let mapping = rack.mappings.get(index as usize)?;
            Some(mapping.min == lo && mapping.max == hi)
        },
        |rack| {
            let mapping = rack.mappings.get_mut(index as usize).ok_or(INVALID)?;
            mapping.min = lo;
            mapping.max = hi;
            rack.apply_initial_macros().map_err(|_| INVALID)?;
            Ok(1)
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_set_mapping_curve(
    e: *mut NotaEngine,
    t: i32,
    mi: i32,
    index: i32,
    curve: i32,
) -> i32 {
    let curve = curve.clamp(0, 3);
    edit_metadata(
        e,
        t,
        mi,
        (0, 1),
        |rack| Some(rack.mappings.get(index as usize)?.curve == curve),
        |rack| {
            rack.mappings.get_mut(index as usize).ok_or(INVALID)?.curve = curve;
            rack.apply_initial_macros().map_err(|_| INVALID)?;
            Ok(1)
        },
    )
}

unsafe fn input_string<'a>(pointer: *const c_char) -> Option<&'a str> {
    if pointer.is_null() {
        Some("")
    } else {
        // SAFETY: The caller of this helper specified the FFI C string precondition.
        unsafe { CStr::from_ptr(pointer) }.to_str().ok()
    }
}

unsafe fn output<T>(pointer: *mut T, value: T) {
    if !pointer.is_null() && pointer.is_aligned() {
        // SAFETY: The caller of this helper specified the FFI output precondition.
        unsafe { pointer.write(value) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_activity(
    e: *const NotaEngine,
    track: i32,
    device: i32,
    chain: i32,
) -> f32 {
    midi_host(device).map_or(0.0, |host| {
        crate::rack::observation::meter(e, track, host, chain)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_device_last_in(
    e: *const NotaEngine,
    track: i32,
    device: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    midi_host(device).map_or(-1, |host| {
        crate::rack::observation::midi_last(e, track, host, chain, slot, true)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_device_last_out(
    e: *const NotaEngine,
    track: i32,
    device: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    midi_host(device).map_or(-1, |host| {
        crate::rack::observation::midi_last(e, track, host, chain, slot, false)
    })
}

/// # Safety
/// A non-null output points to cap writable floats if cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midirack_chain_device_scope(
    e: *const NotaEngine,
    track: i32,
    device: i32,
    chain: i32,
    slot: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    midi_host(device).map_or(0, |host| unsafe {
        crate::rack::observation::midi_scope(e, track, host, chain, slot, out, cap)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midirack_chain_device_command(
    e: *mut NotaEngine,
    track: i32,
    device: i32,
    chain: i32,
    slot: i32,
    command: i32,
) {
    if let Some(host) = midi_host(device) {
        crate::rack::observation::midi_command(e, track, host, chain, slot, command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::midi::nota_track_add_midi_effect,
        history::{nota_engine_can_undo, nota_engine_clear_undo_history, nota_engine_undo},
        track_instrument::nota_engine_add_instrument_track,
    };

    #[test]
    fn midi_rack_metadata_has_one_undo_and_same_values_have_none() {
        let engine = crate::nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        let slot = nota_track_add_midi_effect(engine, track, 6);
        assert_eq!(slot, 0);
        let index = nota_midirack_add_macro_mapping(engine, track, slot, 0, 0, -3, 0, 0.1, 0.9);
        assert_eq!(index, 0);
        nota_engine_clear_undo_history(engine);

        unsafe {
            nota_midirack_set_chain_name(engine, track, slot, 0, c"Arp lead".as_ptr());
            nota_midirack_set_chain_name(engine, track, slot, 0, c"Arp lead".as_ptr());
            nota_midirack_set_macro_name(engine, track, slot, 0, c"Rate".as_ptr());
            nota_midirack_set_macro_name(engine, track, slot, 0, c"Rate".as_ptr());
        }
        assert_eq!(
            nota_midirack_set_mapping_curve(engine, track, slot, index, 2),
            1
        );
        assert_eq!(
            nota_midirack_set_mapping_curve(engine, track, slot, index, 2),
            1
        );
        assert_eq!(
            nota_midirack_set_mapping_range(engine, track, slot, index, 0.2, 0.8),
            1
        );
        assert_eq!(
            nota_midirack_set_mapping_range(engine, track, slot, index, 0.2, 0.8),
            1
        );
        assert_eq!(
            nota_midirack_set_mapping_curve(engine, track, slot, 3, 2),
            0
        );

        let snapshot = || {
            access(engine, None, None, |engine| {
                let rack = read_rack(engine, track, MIDI_BASE).ok()?;
                Some((
                    rack.mappings[0].min,
                    rack.mappings[0].curve,
                    rack.macro_names[0].is_empty(),
                    rack.chains[0].name.is_empty(),
                ))
            })
            .unwrap()
        };
        assert_eq!(snapshot().0, 0.2);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(snapshot().0, 0.1);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(snapshot().1, 0);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert!(snapshot().2);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert!(snapshot().3);
        assert_eq!(nota_engine_can_undo(engine), 0);
        nota_engine_clear_undo_history(engine);
        crate::nota_engine_destroy(engine);
    }
}

#[cfg(test)]
mod replay_tests;
