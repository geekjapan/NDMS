// SPDX-License-Identifier: AGPL-3.0-only
// Windows ASIO ABI for the Nota port. See AUTHORS.

use std::ffi::c_void;

use windows_sys::core::GUID;

pub(super) const OK: i32 = 0;

#[repr(C)]
pub(super) struct Interface {
    pub(super) vtable: *const Vtable,
}

// Windows uses 32-bit long on both supported architectures. The first three
// slots are IUnknown. Both targets have a unified calling convention.
#[repr(C)]
pub(super) struct Vtable {
    pub(super) query_interface:
        unsafe extern "system" fn(*mut Interface, *const GUID, *mut *mut c_void) -> i32,
    pub(super) add_ref: unsafe extern "system" fn(*mut Interface) -> u32,
    pub(super) release: unsafe extern "system" fn(*mut Interface) -> u32,
    pub(super) init: unsafe extern "system" fn(*mut Interface, *mut c_void) -> i32,
    pub(super) name: unsafe extern "system" fn(*mut Interface, *mut u8),
    pub(super) version: unsafe extern "system" fn(*mut Interface) -> i32,
    pub(super) error: unsafe extern "system" fn(*mut Interface, *mut u8),
    pub(super) start: unsafe extern "system" fn(*mut Interface) -> i32,
    pub(super) stop: unsafe extern "system" fn(*mut Interface) -> i32,
    pub(super) channels: unsafe extern "system" fn(*mut Interface, *mut i32, *mut i32) -> i32,
    pub(super) latencies: unsafe extern "system" fn(*mut Interface, *mut i32, *mut i32) -> i32,
    pub(super) buffer_size:
        unsafe extern "system" fn(*mut Interface, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    pub(super) can_rate: unsafe extern "system" fn(*mut Interface, f64) -> i32,
    pub(super) rate: unsafe extern "system" fn(*mut Interface, *mut f64) -> i32,
    pub(super) set_rate: unsafe extern "system" fn(*mut Interface, f64) -> i32,
    pub(super) clock_sources:
        unsafe extern "system" fn(*mut Interface, *mut c_void, *mut i32) -> i32,
    pub(super) set_clock_source: unsafe extern "system" fn(*mut Interface, i32) -> i32,
    pub(super) sample_position:
        unsafe extern "system" fn(*mut Interface, *mut Counter, *mut Counter) -> i32,
    pub(super) channel_info: unsafe extern "system" fn(*mut Interface, *mut ChannelInfo) -> i32,
    pub(super) create_buffers:
        unsafe extern "system" fn(*mut Interface, *mut Buffer, i32, i32, *mut Callbacks) -> i32,
    pub(super) dispose_buffers: unsafe extern "system" fn(*mut Interface) -> i32,
    pub(super) control_panel: unsafe extern "system" fn(*mut Interface) -> i32,
    pub(super) future: unsafe extern "system" fn(*mut Interface, i32, *mut c_void) -> i32,
    pub(super) output_ready: unsafe extern "system" fn(*mut Interface) -> i32,
}

#[repr(C)]
pub(super) struct ChannelInfo {
    pub(super) channel: i32,
    pub(super) input: i32,
    pub(super) active: i32,
    pub(super) group: i32,
    pub(super) format: i32,
    pub(super) name: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub(super) input: i32,
    pub(super) channel: i32,
    pub(super) halves: [*mut u8; 2],
}

#[repr(C)]
pub(super) struct Counter {
    pub(super) high: u32,
    pub(super) low: u32,
}

// The Windows time layout is packed to four bytes. Only its prefix is read.
#[repr(C, packed(4))]
pub(super) struct Time {
    pub(super) reserved: [i32; 4],
    pub(super) speed: f64,
    pub(super) system_time: Counter,
    pub(super) position: Counter,
    pub(super) sample_rate: f64,
    pub(super) flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Callbacks {
    pub(super) buffer_switch: extern "C" fn(i32, i32),
    pub(super) sample_rate_changed: extern "C" fn(f64),
    pub(super) message: extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    pub(super) buffer_switch_with_time: unsafe extern "C" fn(*mut Time, i32, i32) -> *mut Time,
}

const _: () = {
    assert!(std::mem::size_of::<ChannelInfo>() == 52);
    assert!(std::mem::size_of::<Buffer>() == 24);
    assert!(std::mem::offset_of!(Time, position) == 32);
    assert!(std::mem::offset_of!(Time, flags) == 48);
    assert!(std::mem::size_of::<Callbacks>() == 32);
    assert!(std::mem::offset_of!(Vtable, output_ready) == 23 * 8);
};
