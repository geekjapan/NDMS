// SPDX-License-Identifier: AGPL-3.0-only
//! One file with several plug-ins. Without a chosen ID the entry point returns the container.

use super::*;
use std::ffi::CStr;

/// The last two are what a careless shell may return: a repeated class and one that fails.
const CLASSES: [(i32, &CStr); 4] = [
    (ID, c"NDMS Gain"),
    (i32::from_be_bytes(*b"NDG3"), c" NDMS Second Gain "),
    (ID, c"NDMS Gain"),
    (i32::from_be_bytes(*b"NDXX"), c"NDMS Broken"),
];

fn ask(host: HostCallbackProc, op: HostOp, data: *mut c_void) -> isize {
    host(ptr::null_mut(), op as i32, 0, 0, data, 0.0)
}

pub fn selected(host: HostCallbackProc) -> Option<i32> {
    let id = ask(host, HostOp::CurrentId, ptr::null_mut()) as i32;
    (id != 0).then_some(id)
}

pub fn opens(id: i32) -> bool {
    CLASSES[..2].iter().any(|(known, _)| *known == id)
}

pub fn open(host: HostCallbackProc) -> *mut AEffect {
    let feature = c"shellCategory".as_ptr().cast_mut().cast();
    if ask(host, HostOp::CanDo, feature) != 1 {
        return ptr::null_mut();
    }
    Box::into_raw(Box::new(AEffect {
        magic: VST_MAGIC,
        dispatcher: dispatch,
        _process: process,
        setParameter: set_parameter,
        getParameter: parameter,
        numPrograms: 0,
        numParams: 0,
        numInputs: 0,
        numOutputs: 0,
        flags: 0,
        reserved1: 0,
        reserved2: 0,
        initialDelay: 0,
        _realQualities: 0,
        _offQualities: 0,
        _ioRatio: 1.0,
        object: Box::into_raw(Box::new(0_usize)).cast(),
        user: ptr::null_mut(),
        uniqueId: i32::from_be_bytes(*b"NDSH"),
        version: 1,
        processReplacing: process,
        processReplacingF64: process_double,
        future: [0; 56],
    }))
}

extern "C" fn dispatch(
    effect: *mut AEffect,
    opcode: i32,
    _index: i32,
    _value: isize,
    data: *mut c_void,
    _number: f32,
) -> isize {
    let next = unsafe { (*effect).object.cast::<usize>() };
    match OpCode::try_from(opcode) {
        Ok(OpCode::Shutdown) => {
            unsafe {
                drop(Box::from_raw(next));
                drop(Box::from_raw(effect));
            }
            1
        }
        Ok(OpCode::GetApiVersion) => 2400,
        Ok(OpCode::GetCategory) => Category::Shell as isize,
        Ok(OpCode::GetProductName) => text(data, b"NDMS Shell\0"),
        Ok(OpCode::GetVendorName) => text(data, b"NDMS\0"),
        Ok(OpCode::ShellGetNextPlugin) => {
            let next = unsafe { &mut *next };
            let Some((id, name)) = CLASSES.get(*next) else {
                return 0;
            };
            *next += 1;
            text(data, name.to_bytes_with_nul());
            *id as isize
        }
        _ => 0,
    }
}
