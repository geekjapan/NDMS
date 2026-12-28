// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::{CString, c_char};
use std::mem::{align_of, offset_of, size_of};

use ndms_io::gamepad::{self, AXES};

use crate::{NotaEngine, access};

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

pub(crate) struct Gamepad {
    source: gamepad::Gamepad,
    text: CString,
}

impl Default for Gamepad {
    fn default() -> Self {
        Self {
            source: gamepad::Gamepad::for_slots(),
            text: CString::default(),
        }
    }
}

impl Gamepad {
    fn text(
        &mut self,
        index: i32,
        field: impl FnOnce(gamepad::Device) -> CString,
    ) -> *const c_char {
        let Some(pad) = usize::try_from(index)
            .ok()
            .and_then(|i| self.source.device(i))
        else {
            return c"".as_ptr();
        };
        self.text = field(pad);
        self.text.as_ptr()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_start(engine: *mut NotaEngine) {
    access(engine, (), (), |engine| engine.gamepad.source.start());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_stop(engine: *mut NotaEngine) {
    access(engine, (), (), |engine| engine.gamepad.source.stop());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_count(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |engine| engine.gamepad.source.count() as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_uid(engine: *mut NotaEngine, index: i32) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |engine| {
        engine.gamepad.text(index, |pad| {
            CString::new(pad.id.to_string()).expect("numeric gamepad UID")
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_gamepad_name(engine: *mut NotaEngine, index: i32) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |engine| {
        engine.gamepad.text(index, |pad| pad.name)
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
        let mut count = 0;
        engine
            .gamepad
            .source
            .drain_slots(max as usize, |slot, edge| {
                unsafe {
                    out.add(count).write(NotaGamepadButtonEvent {
                        pressed: i32::from(edge.pressed),
                        button_id: edge.button,
                        pad: slot as i32,
                    });
                }
                count += 1;
            }) as i32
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
        let Some(device) = engine.gamepad.source.device(pad as usize) else {
            return 0;
        };
        let count = (max as usize).min(AXES);
        unsafe { device.axes.as_ptr().copy_to_nonoverlapping(out, count) };
        count as i32
    })
}

#[cfg(test)]
mod tests;
