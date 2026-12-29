// SPDX-License-Identifier: AGPL-3.0-only

use std::{ffi::c_void, ptr, slice};
use vst::{
    api::{AEffect, HostCallbackProc, PluginFlags, consts::VST_MAGIC},
    host::OpCode as HostOp,
    plugin::{Category, OpCode},
};

#[cfg(all(
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
#[cfg_attr(not(target_os = "macos"), path = "portable_editor.rs")]
mod editor;

const EDITOR: bool = cfg!(all(
    feature = "editor",
    any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux"
    )
));
const PROBE: bool = cfg!(all(feature = "editor", target_os = "macos"));

#[cfg(feature = "shell")]
mod shell;
#[cfg(feature = "transport")]
mod transport;

const INSTRUMENT: bool = cfg!(feature = "instrument");
const ID: i32 = i32::from_be_bytes(if INSTRUMENT { *b"NDN2" } else { *b"NDG2" });
const KEY_CHANNELS: usize = if cfg!(feature = "mono") {
    1
} else if cfg!(feature = "sidechain") {
    2
} else {
    0
};
const FRAMES: i32 = 64;
const BLOCK_SIZE: isize = 64;
const NO_CHUNK_GAIN: f32 = 0.3125;
const PROGRAM_CHUNK_GAIN: f32 = 0.4375;

struct Gain {
    host: HostCallbackProc,
    #[cfg(feature = "instrument")]
    notes: [Option<f32>; 64],
    #[cfg(feature = "instrument")]
    note_level: f32,
    program: usize,
    presets: [[u8; 4]; 2],
    padded_bank: Vec<u8>,
    ready: bool,
    rate: f32,
    block: isize,
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    editor: editor::FixtureEditor,
}

#[unsafe(no_mangle)]
pub extern "C" fn VSTPluginMain(host: HostCallbackProc) -> *mut AEffect {
    if host(
        ptr::null_mut(),
        HostOp::Version as i32,
        0,
        0,
        ptr::null_mut(),
        0.0,
    ) < 2400
    {
        return ptr::null_mut();
    }
    #[cfg(feature = "shell")]
    let id = match shell::selected(host) {
        Some(id) if shell::opens(id) => id,
        Some(_) => return ptr::null_mut(),
        None => return shell::open(host),
    };
    #[cfg(not(feature = "shell"))]
    let id = ID;
    let gain = Box::new(Gain {
        host,
        #[cfg(feature = "instrument")]
        notes: [None; 64],
        #[cfg(feature = "instrument")]
        note_level: 0.0,
        program: 0,
        presets: [0.5_f32.to_le_bytes(), 0.375_f32.to_le_bytes()],
        padded_bank: Vec::new(),
        ready: false,
        rate: 0.0,
        block: 0,
        #[cfg(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        ))]
        editor: editor::FixtureEditor::default(),
    });
    Box::into_raw(Box::new(AEffect {
        magic: VST_MAGIC,
        dispatcher: dispatch,
        _process: process,
        setParameter: set_parameter,
        getParameter: parameter,
        numPrograms: 2,
        numParams: if PROBE { 2 } else { 1 },
        numInputs: if INSTRUMENT {
            0
        } else {
            2 + KEY_CHANNELS as i32
        },
        numOutputs: 2,
        flags: (PluginFlags::CAN_REPLACING
            | if INSTRUMENT {
                PluginFlags::IS_SYNTH
            } else {
                PluginFlags::empty()
            }
            | PluginFlags::PROGRAM_CHUNKS
            | if EDITOR {
                PluginFlags::HAS_EDITOR
            } else {
                PluginFlags::empty()
            })
        .bits(),
        reserved1: 0,
        reserved2: 0,
        initialDelay: 0,
        _realQualities: 0,
        _offQualities: 0,
        _ioRatio: 1.0,
        object: Box::into_raw(gain).cast(),
        user: ptr::null_mut(),
        uniqueId: id,
        version: 1,
        processReplacing: process,
        processReplacingF64: process_double,
        future: [0; 56],
    }))
}

extern "C" fn dispatch(
    effect: *mut AEffect,
    opcode: i32,
    index: i32,
    value: isize,
    data: *mut c_void,
    number: f32,
) -> isize {
    // This fixture is used by a single isolated worker.
    if opcode == OpCode::Shutdown as i32 {
        unsafe {
            let effect = Box::from_raw(effect);
            drop(Box::from_raw(effect.object.cast::<Gain>()));
        }
        return 1;
    }
    let gain = unsafe { &mut *(*effect).object.cast::<Gain>() };
    match OpCode::try_from(opcode) {
        Ok(OpCode::GetApiVersion) => 2400,
        Ok(OpCode::GetCategory) if INSTRUMENT => Category::Synth as isize,
        Ok(OpCode::GetCategory) => Category::Mastering as isize,
        Ok(OpCode::GetProductName) if INSTRUMENT => text(data, b"NDMS Note\0"),
        Ok(OpCode::GetProductName) => text(data, b"NDMS Gain\0"),
        #[cfg(feature = "instrument")]
        Ok(OpCode::ProcessEvents) if !data.is_null() => {
            let events = unsafe { &*data.cast::<vst::api::Events>() };
            for event in events.events() {
                if let vst::event::Event::Midi(event) = event {
                    let [status, _, velocity] = event.data;
                    if let Some(level) = gain.notes.get_mut(event.delta_frames as usize) {
                        match status & 0xf0 {
                            0x80 => *level = Some(0.0),
                            0x90 => *level = Some(f32::from(velocity) / 64.0),
                            _ => {}
                        }
                    }
                }
            }
            1
        }
        Ok(OpCode::GetVendorName) => text(data, b"NDMS\0"),
        Ok(OpCode::GetParameterName) if index == 0 => text(data, b"Gain\0"),
        Ok(OpCode::GetParameterDisplay) if index == 0 => {
            let value = f32::from_le_bytes(gain.presets[gain.program]);
            text(data, format!("{:.0}\0", 100.0 * value).as_bytes())
        }
        Ok(OpCode::GetParameterLabel) if index == 0 => text(data, b"%\0"),
        #[cfg(all(feature = "editor", target_os = "macos"))]
        Ok(OpCode::GetParameterName) if index == 1 => text(data, b"Probe\0"),
        #[cfg(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        ))]
        Ok(
            op @ (OpCode::EditorGetRect
            | OpCode::EditorOpen
            | OpCode::EditorClose
            | OpCode::EditorIdle),
        ) => gain
            .editor
            .dispatch(gain.host, effect, op, data, &mut gain.presets[gain.program]),
        Ok(OpCode::SetSampleRate) => {
            gain.rate = number;
            1
        }
        Ok(OpCode::SetBlockSize) => {
            gain.block = value;
            1
        }
        Ok(OpCode::StateChanged) => {
            gain.ready = value != 0;
            #[cfg(feature = "instrument")]
            if !gain.ready {
                gain.notes.fill(None);
                gain.note_level = 0.0;
            }
            1
        }
        Ok(OpCode::GetCurrentPresetNum) => gain.program as isize,
        Ok(OpCode::ChangePreset) if matches!(value, 0 | 1) => {
            gain.program = value as usize;
            1
        }
        Ok(OpCode::GetData) if !data.is_null() => {
            let current = f32::from_le_bytes(gain.presets[gain.program]);
            let bytes = match index {
                0 if !gain.padded_bank.is_empty() => {
                    gain.padded_bank[..8].copy_from_slice(gain.presets.as_flattened());
                    &gain.padded_bank
                }
                _ if current == NO_CHUNK_GAIN => return 0,
                0 if current == PROGRAM_CHUNK_GAIN => return 0,
                0 => gain.presets.as_flattened(),
                1 => gain.presets[gain.program].as_slice(),
                _ => return 0,
            };
            unsafe { data.cast::<*const u8>().write(bytes.as_ptr()) };
            bytes.len() as isize
        }
        Ok(OpCode::SetData) if index == 1 && value == 5 && !data.is_null() => {
            if unsafe { data.cast::<[u8; 5]>().read() } == *b"canon" {
                gain.presets[gain.program] = PROGRAM_CHUNK_GAIN.to_le_bytes();
                return 1;
            }
            0
        }
        Ok(OpCode::SetData) if value == 6 && !data.is_null() => {
            let command = unsafe { data.cast::<[u8; 6]>().read() };
            if index == 1 && command == *b"switch" {
                gain.program = 0;
                gain.presets[0] = 0.0_f32.to_le_bytes();
                return 1;
            }
            gain.presets[gain.program] = 0.0_f32.to_le_bytes();
            -isize::from(command != *b"mutate")
        }
        Ok(OpCode::SetData)
            if index == 0
                && (value == 11 || (32744..=32764).contains(&value))
                && !data.is_null() =>
        {
            let header = unsafe { data.cast::<[u8; 11]>().read() };
            let length = u16::from_le_bytes([header[8], header[9]]) as usize;
            if !(32744..=32764).contains(&length) {
                return -1;
            }
            gain.presets = unsafe { data.cast::<[[u8; 4]; 2]>().read() };
            gain.program = 0;
            gain.padded_bank.resize(length, 0);
            gain.padded_bank[..11].copy_from_slice(&header);
            unsafe { (*effect).numPrograms = i32::from(header[10]) };
            1
        }
        Ok(OpCode::SetData) if index == 0 && value == 8 && !data.is_null() => {
            gain.padded_bank.clear();
            gain.presets = unsafe { data.cast::<[[u8; 4]; 2]>().read() };
            gain.program = 0;
            1
        }
        Ok(OpCode::SetData) if matches!(index, 0 | 1) && value == 4 && !data.is_null() => {
            let bytes = unsafe { data.cast::<[u8; 4]>().read() };
            if (0.0..=1.0).contains(&f32::from_le_bytes(bytes)) {
                gain.presets[if index == 0 { 0 } else { gain.program }] = bytes;
                return isize::from(index == 0);
            }
            0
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

extern "C" fn set_parameter(effect: *mut AEffect, index: i32, parameter: f32) {
    #[cfg(all(feature = "editor", target_os = "macos"))]
    if index == 1 {
        let gain = unsafe { &mut *(*effect).object.cast::<Gain>() };
        gain.editor.command(gain.host, effect, parameter);
        return;
    }
    if index == 0 && (0.0..=1.0).contains(&parameter) {
        let gain = unsafe { &mut *(*effect).object.cast::<Gain>() };
        gain.presets[gain.program] = parameter.to_le_bytes();
    }
}

extern "C" fn parameter(effect: *mut AEffect, index: i32) -> f32 {
    let gain = unsafe { &*(*effect).object.cast::<Gain>() };
    if index == 0 {
        f32::from_le_bytes(gain.presets[gain.program])
    } else if PROBE && index == 1 {
        #[cfg(all(feature = "editor", target_os = "macos"))]
        return gain.editor.status;
        #[cfg(not(all(feature = "editor", target_os = "macos")))]
        return 0.0;
    } else {
        0.0
    }
}

extern "C" fn process(
    effect: *mut AEffect,
    inputs: *const *const f32,
    outputs: *mut *mut f32,
    frames: i32,
) {
    let gain = unsafe { &*(*effect).object.cast::<Gain>() };
    let process_level = (gain.host)(
        effect,
        HostOp::GetCurrentProcessLevel as i32,
        0,
        0,
        ptr::null_mut(),
        0.0,
    );
    let reported_rate = (gain.host)(
        effect,
        HostOp::GetSampleRate as i32,
        0,
        0,
        ptr::null_mut(),
        0.0,
    );
    let configured = gain.ready
        && gain.rate == reported_rate as f32
        && (8_000.0..=192_000.0).contains(&gain.rate)
        && gain.block == BLOCK_SIZE
        && frames == FRAMES
        && matches!(process_level, 2 | 4);
    let volume = if configured {
        f32::from_le_bytes(gain.presets[gain.program])
    } else {
        f32::NAN
    };
    if !(0..=FRAMES).contains(&frames) {
        return;
    }
    #[cfg(feature = "instrument")]
    if INSTRUMENT {
        let gain = unsafe { &mut *(*effect).object.cast::<Gain>() };
        for frame in 0..frames as usize {
            if let Some(level) = gain.notes[frame].take() {
                gain.note_level = level;
            }
            for channel in 0..2 {
                unsafe {
                    (*outputs.add(channel))
                        .add(frame)
                        .write(gain.note_level * volume)
                };
            }
        }
        return;
    }
    #[cfg(feature = "transport")]
    if configured {
        transport::render(gain.host, effect, outputs);
        return;
    }
    for channel in 0..2 {
        let source = unsafe { slice::from_raw_parts(*inputs.add(channel), frames as usize) };
        let target = unsafe { slice::from_raw_parts_mut(*outputs.add(channel), frames as usize) };
        for (index, (target, source)) in target.iter_mut().zip(source).enumerate() {
            let key = if KEY_CHANNELS == 0 {
                0.0
            } else {
                unsafe { *(*inputs.add(2 + channel.min(KEY_CHANNELS - 1))).add(index) }
            };
            *target = source * volume + key;
        }
    }
}

extern "C" fn process_double(_: *mut AEffect, _: *const *const f64, _: *mut *mut f64, _: i32) {
    // The fixture advertises only f32 replacement.
}
