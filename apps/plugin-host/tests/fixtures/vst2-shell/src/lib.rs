// SPDX-License-Identifier: AGPL-3.0-only

//! A VST2 shell. The host picks one plug-in of the file by its ID while the entry point runs.

use std::{ffi::c_void, ptr, slice};
use vst::{
    api::{AEffect, Events, HostCallbackProc, PluginFlags, consts::VST_MAGIC},
    event::Event,
    host::OpCode as HostOp,
    plugin::{Category, OpCode},
};

const SHELL: i32 = i32::from_be_bytes(*b"NDSH");
const GAIN: i32 = i32::from_be_bytes(*b"NDSG");
const NOTE: i32 = i32::from_be_bytes(*b"NDSN");
/// Listed, but the entry point refuses to create it.
const BROKEN: i32 = i32::from_be_bytes(*b"NDSB");
/// Listed, but the created plug-in reports the ID of the gain effect.
const ALIAS: i32 = i32::from_be_bytes(*b"NDSA");
const ENTRIES: &[(i32, &[u8])] = if cfg!(feature = "empty") {
    &[(BROKEN, b"NDMS Shell Broken\0")]
} else {
    &[
        (GAIN, b"NDMS Shell Gain\0"),
        (BROKEN, b"NDMS Shell Broken\0"),
        (ALIAS, b"NDMS Shell Alias\0"),
        (NOTE, b"NDMS Shell Note\0"),
        (GAIN, b"NDMS Shell Gain Again\0"),
    ]
};

struct Plugin {
    host: HostCallbackProc,
    id: i32,
    next: usize,
    value: f32,
    level: f32,
}

#[unsafe(no_mangle)]
pub extern "C" fn VSTPluginMain(host: HostCallbackProc) -> *mut AEffect {
    let current = HostOp::CurrentId as i32;
    let id = match host(ptr::null_mut(), current, 0, 0, ptr::null_mut(), 0.0) as i32 {
        0 | SHELL => SHELL,
        GAIN | ALIAS => GAIN,
        NOTE => NOTE,
        _ => return ptr::null_mut(),
    };
    if cfg!(feature = "slow") && id != SHELL {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    let plugin = Box::new(Plugin {
        host,
        id,
        next: 0,
        value: 0.5,
        level: 0.0,
    });
    let mut flags = PluginFlags::CAN_REPLACING;
    flags.set(PluginFlags::IS_SYNTH, id == NOTE);
    Box::into_raw(Box::new(AEffect {
        magic: VST_MAGIC,
        dispatcher: dispatch,
        _process: process,
        setParameter: set_parameter,
        getParameter: parameter,
        numPrograms: 0,
        numParams: i32::from(id != SHELL),
        numInputs: if id == GAIN { 2 } else { 0 },
        numOutputs: if id == SHELL { 0 } else { 2 },
        flags: flags.bits(),
        reserved1: 0,
        reserved2: 0,
        initialDelay: 0,
        _realQualities: 0,
        _offQualities: 0,
        _ioRatio: 1.0,
        object: Box::into_raw(plugin).cast(),
        user: ptr::null_mut(),
        uniqueId: id,
        version: 1,
        processReplacing: process,
        processReplacingF64: process_double,
        future: [0; 56],
    }))
}

fn plugin<'a>(effect: *mut AEffect) -> &'a mut Plugin {
    // This fixture is used by a single isolated worker.
    unsafe { &mut *(*effect).object.cast() }
}

extern "C" fn dispatch(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    _: isize,
    data: *mut c_void,
    _: f32,
) -> isize {
    if opcode == OpCode::Shutdown as i32 {
        unsafe {
            let effect = Box::from_raw(effect);
            drop(Box::from_raw(effect.object.cast::<Plugin>()));
        }
        return 1;
    }
    let plugin = plugin(effect);
    match OpCode::try_from(opcode) {
        Ok(OpCode::GetApiVersion) => 2400,
        Ok(OpCode::GetCategory) => match plugin.id {
            SHELL => Category::Shell as isize,
            NOTE => Category::Synth as isize,
            _ => Category::Effect as isize,
        },
        Ok(OpCode::ShellGetNextPlugin) if plugin.id == SHELL => {
            let shells = c"shellCategory".as_ptr().cast_mut().cast();
            if (plugin.host)(effect, HostOp::CanDo as i32, 0, 0, shells, 0.0) != 1 {
                return 0;
            }
            let entry = ENTRIES.get(plugin.next);
            plugin.next = if entry.is_some() { plugin.next + 1 } else { 0 };
            entry.map_or(0, |(id, name)| {
                text(data, name);
                *id as isize
            })
        }
        Ok(OpCode::GetProductName) => match plugin.id {
            SHELL => text(data, b"NDMS Shell\0"),
            NOTE => text(data, b"Note\0"),
            _ => text(data, b"Gain\0"),
        },
        Ok(OpCode::GetVendorName) => text(data, b"NDMS\0"),
        Ok(OpCode::GetParameterName) if index == 0 => text(data, b"Level\0"),
        Ok(OpCode::ProcessEvents) if plugin.id == NOTE && !data.is_null() => {
            for event in unsafe { &*data.cast::<Events>() }.events() {
                if let Event::Midi(event) = event {
                    let [status, _, velocity] = event.data;
                    match status & 0xf0 {
                        0x80 => plugin.level = 0.0,
                        0x90 => plugin.level = f32::from(velocity) / 64.0,
                        _ => {}
                    }
                }
            }
            1
        }
        _ => 0,
    }
}

fn text(data: *mut c_void, bytes: &[u8]) -> isize {
    if data.is_null() {
        return 0;
    }
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast(), bytes.len()) };
    1
}

extern "C" fn set_parameter(effect: *mut AEffect, index: i32, value: f32) {
    if index == 0 && (0.0..=1.0).contains(&value) {
        plugin(effect).value = value;
    }
}

extern "C" fn parameter(effect: *mut AEffect, index: i32) -> f32 {
    if index == 0 { plugin(effect).value } else { 0.0 }
}

extern "C" fn process(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    frames: i32,
) {
    let plugin = plugin(effect);
    let frames = frames.max(0) as usize;
    for channel in 0..2 {
        let target = unsafe { slice::from_raw_parts_mut(*outputs.add(channel), frames) };
        if plugin.id == NOTE {
            target.fill(plugin.level * plugin.value);
            continue;
        }
        let source = unsafe { slice::from_raw_parts(*inputs.add(channel), frames) };
        for (target, source) in target.iter_mut().zip(source) {
            *target = source * plugin.value;
        }
    }
}

extern "C" fn process_double(_: *mut AEffect, _: *const *const f64, _: *mut *mut f64, _: i32) {
    // The fixture advertises only f32 replacement.
}
