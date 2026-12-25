// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::{CString, c_char};
use std::mem::{align_of, offset_of, size_of};
use std::sync::{Arc, Mutex};

#[cfg(any(target_os = "macos", test))]
use std::{
    collections::VecDeque,
    ffi::CStr,
    sync::mpsc::{Receiver, Sender},
    thread::JoinHandle,
};

use crate::{NotaEngine, access};

#[cfg(target_os = "macos")]
mod macos;

const AXES: usize = 6;
#[cfg(any(target_os = "macos", test))]
const BUTTON_IDS: [i32; 12] = [1, 2, 3, 4, 5, 6, 7, 8, -1000, -1001, -1002, -1003];
#[cfg(any(target_os = "macos", test))]
const MAX_PADS: usize = 8;
#[cfg(any(target_os = "macos", test))]
const EDGE_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct NotaGamepadButtonEvent {
    pressed: i32,
    button_id: i32,
    pad: i32,
}

const _: () = {
    assert!(size_of::<NotaGamepadButtonEvent>() == 12);
    assert!(align_of::<NotaGamepadButtonEvent>() == 4);
    assert!(offset_of!(NotaGamepadButtonEvent, pressed) == 0);
    assert!(offset_of!(NotaGamepadButtonEvent, button_id) == 4);
    assert!(offset_of!(NotaGamepadButtonEvent, pad) == 8);
};

#[cfg(any(target_os = "macos", test))]
struct Reading<'a> {
    token: usize,
    name: &'a CStr,
    buttons: [bool; BUTTON_IDS.len()],
    axes: [f32; AXES],
}

struct Device {
    uid: CString,
    name: CString,
    axes: [i32; AXES],
    #[cfg(any(target_os = "macos", test))]
    token: usize,
    #[cfg(any(target_os = "macos", test))]
    buttons: [bool; BUTTON_IDS.len()],
}

#[derive(Default)]
struct Input {
    devices: Vec<Device>,
    #[cfg(any(target_os = "macos", test))]
    edges: VecDeque<(usize, usize, bool)>,
    #[cfg(any(target_os = "macos", test))]
    next_uid: u64,
}

impl Input {
    #[cfg(any(target_os = "macos", test))]
    fn update(&mut self, frames: &[Reading<'_>]) {
        let frames = &frames[..frames.len().min(MAX_PADS)];
        let attached = |token| frames.iter().any(|frame| frame.token == token);
        self.devices.retain(|device| attached(device.token));
        self.edges.retain(|(token, _, _)| attached(*token));

        for frame in frames {
            let index = self.devices.iter().position(|pad| pad.token == frame.token);
            let index = index.unwrap_or_else(|| {
                self.next_uid = self.next_uid.wrapping_add(1);
                self.devices.push(Device {
                    token: frame.token,
                    uid: CString::new(format!("gc-{}", self.next_uid)).expect("numeric uid"),
                    name: frame.name.to_owned(),
                    buttons: [false; BUTTON_IDS.len()],
                    axes: [64, 64, 64, 64, 0, 0],
                });
                self.devices.len() - 1
            });
            let pad = &mut self.devices[index];
            pad.axes = std::array::from_fn(|axis| axis_value(axis, frame.axes[axis]));
            for (button, (&before, &after)) in pad.buttons.iter().zip(&frame.buttons).enumerate() {
                if before != after && self.edges.len() < EDGE_CAPACITY {
                    self.edges.push_back((pad.token, button, after));
                }
            }
            pad.buttons = frame.buttons;
        }
    }

    fn next_event(&mut self) -> Option<NotaGamepadButtonEvent> {
        #[cfg(any(target_os = "macos", test))]
        {
            while let Some((token, button, pressed)) = self.edges.pop_front() {
                if let Some(slot) = self.devices.iter().position(|device| device.token == token) {
                    return Some(NotaGamepadButtonEvent {
                        pressed: i32::from(pressed),
                        button_id: BUTTON_IDS[button],
                        pad: slot as i32,
                    });
                }
            }
        }
        None
    }
}

#[cfg(any(target_os = "macos", test))]
fn axis_value(axis: usize, value: f32) -> i32 {
    let value = if value.is_finite() { value } else { 0.0 };
    if axis >= 4 {
        return (value.clamp(0.0, 1.0) * 127.0).round() as i32;
    }
    let deadzone = 0.10;
    let value = value.clamp(-1.0, 1.0);
    let distance = ((value.abs() - deadzone) / (1.0 - deadzone)).max(0.0);
    (distance.copysign(value) * 63.5 + 63.5).round() as i32
}

#[cfg(any(target_os = "macos", test))]
struct Worker {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct Gamepad {
    inputs: Arc<Mutex<Input>>,
    text: CString,
    #[cfg(any(target_os = "macos", test))]
    worker: Option<Worker>,
}

impl Gamepad {
    fn start(&mut self) {
        // The original ABI exposes no gamepad input on non-macOS platforms.
        #[cfg(target_os = "macos")]
        self.start_worker(macos::run);
    }

    #[cfg(any(target_os = "macos", test))]
    fn start_worker(&mut self, run: impl FnOnce(Arc<Mutex<Input>>, Receiver<()>) + Send + 'static) {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.thread.is_finished())
        {
            return;
        }
        self.stop();
        let inputs = Arc::clone(&self.inputs);
        let (stop, receiver) = std::sync::mpsc::channel();
        match std::thread::Builder::new()
            .name("ndms-gamepad".into())
            .spawn(move || run(inputs, receiver))
        {
            Ok(thread) => self.worker = Some(Worker { stop, thread }),
            Err(error) => eprintln!("Could not start NDMS gamepad input: {error}"),
        }
    }

    fn stop(&mut self) {
        #[cfg(any(target_os = "macos", test))]
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop.send(());
            let _ = worker.thread.join();
        }
        if let Ok(mut inputs) = self.inputs.lock() {
            inputs.devices.clear();
            #[cfg(any(target_os = "macos", test))]
            inputs.edges.clear();
        }
    }

    fn name_or_uid(&mut self, index: i32, field: fn(&Device) -> &CString) -> *const c_char {
        let Ok(inputs) = self.inputs.lock() else {
            return c"".as_ptr();
        };
        let Some(pad) = usize::try_from(index)
            .ok()
            .and_then(|index| inputs.devices.get(index))
        else {
            return c"".as_ptr();
        };
        self.text.clone_from(field(pad));
        self.text.as_ptr()
    }
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        self.stop();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_start(engine: *mut NotaEngine) {
    access(engine, (), (), |engine| engine.gamepad.start());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_stop(engine: *mut NotaEngine) {
    access(engine, (), (), |engine| engine.gamepad.stop());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_count(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| {
        engine
            .gamepad
            .inputs
            .lock()
            .map_or(0, |input| input.devices.len() as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_uid(engine: *mut NotaEngine, index: i32) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |engine| {
        engine.gamepad.name_or_uid(index, |pad| &pad.uid)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_name(engine: *mut NotaEngine, index: i32) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |engine| {
        engine.gamepad.name_or_uid(index, |pad| &pad.name)
    })
}

fn valid_output<T>(out: *mut T, max: i32) -> bool {
    !out.is_null()
        && out.is_aligned()
        && max > 0
        && max as usize <= isize::MAX as usize / size_of::<T>()
}

/// # Safety
/// For positive capacity, a non-null output must point to writable storage for that many events.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_gamepad_poll_events(
    engine: *mut NotaEngine,
    out: *mut NotaGamepadButtonEvent,
    max: i32,
) -> i32 {
    if !valid_output(out, max) {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let Ok(mut input) = engine.gamepad.inputs.lock() else {
            return 0;
        };
        let mut count = 0;
        while count < max {
            let Some(event) = input.next_event() else {
                break;
            };
            unsafe { out.add(count as usize).write(event) };
            count += 1;
        }
        count
    })
}

/// # Safety
/// For positive capacity, a non-null output must point to writable storage for that many integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_gamepad_axis_values(
    engine: *mut NotaEngine,
    pad: i32,
    out: *mut i32,
    max: i32,
) -> i32 {
    if !valid_output(out, max) || pad < 0 {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let Ok(input) = engine.gamepad.inputs.lock() else {
            return 0;
        };
        let Some(device) = input.devices.get(pad as usize) else {
            return 0;
        };
        let count = (max as usize).min(AXES);
        unsafe { device.axes.as_ptr().copy_to_nonoverlapping(out, count) };
        count as i32
    })
}

#[cfg(test)]
mod tests;
