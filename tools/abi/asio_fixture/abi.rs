// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

use std::ffi::c_void;

use crate::{Driver, Factory};

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub(crate) const CLSID: Guid = Guid(
    0x8d06_6640,
    0x7bd5,
    0x47e6,
    [0x9b, 0x89, 0xed, 0x27, 0xa6, 0x1b, 0xf1, 0xe3],
);
pub(crate) const IUNKNOWN: Guid = Guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
pub(crate) const ICLASS_FACTORY: Guid = Guid(1, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

pub(crate) const COM_OK: i32 = 0;
pub(crate) const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
pub(crate) const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
pub(crate) const E_POINTER: i32 = 0x8000_4003u32 as i32;
pub(crate) const E_FAIL: i32 = 0x8000_4005u32 as i32;
pub(crate) const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
pub(crate) const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;

pub(crate) const OK: i32 = 0;
pub(crate) const NOT_PRESENT: i32 = -1000;
pub(crate) const HW_MALFUNCTION: i32 = -999;
pub(crate) const INVALID_PARAMETER: i32 = -998;
pub(crate) const INVALID_MODE: i32 = -997;
pub(crate) const NO_CLOCK: i32 = -995;
pub(crate) const FLOAT32_LE: i32 = 19;
pub(crate) const RESET_REQUEST: i32 = 3;
pub(crate) const SUPPORTS_TIME_INFO: i32 = 7;

#[repr(C)]
pub(crate) struct Unknown<T> {
    pub query_interface: unsafe extern "system" fn(*mut T, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut T) -> u32,
    pub release: unsafe extern "system" fn(*mut T) -> u32,
}

#[repr(C)]
pub(crate) struct FactoryVtable {
    pub unknown: Unknown<Factory>,
    pub create_instance:
        unsafe extern "system" fn(*mut Factory, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub lock_server: unsafe extern "system" fn(*mut Factory, i32) -> i32,
}

// The IASIO slots use the native C++ instance ABI on Windows x64 and ARM64.
#[repr(C)]
pub(crate) struct DriverVtable {
    pub unknown: Unknown<Driver>,
    pub init: unsafe extern "C" fn(*mut Driver, *mut c_void) -> i32,
    pub get_driver_name: unsafe extern "C" fn(*mut Driver, *mut u8),
    pub get_driver_version: unsafe extern "C" fn(*mut Driver) -> i32,
    pub get_error_message: unsafe extern "C" fn(*mut Driver, *mut u8),
    pub start: unsafe extern "C" fn(*mut Driver) -> i32,
    pub stop: unsafe extern "C" fn(*mut Driver) -> i32,
    pub get_channels: unsafe extern "C" fn(*mut Driver, *mut i32, *mut i32) -> i32,
    pub get_latencies: unsafe extern "C" fn(*mut Driver, *mut i32, *mut i32) -> i32,
    pub get_buffer_size:
        unsafe extern "C" fn(*mut Driver, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    pub can_sample_rate: unsafe extern "C" fn(*mut Driver, f64) -> i32,
    pub get_sample_rate: unsafe extern "C" fn(*mut Driver, *mut f64) -> i32,
    pub set_sample_rate: unsafe extern "C" fn(*mut Driver, f64) -> i32,
    pub get_clock_sources: unsafe extern "C" fn(*mut Driver, *mut ClockSource, *mut i32) -> i32,
    pub set_clock_source: unsafe extern "C" fn(*mut Driver, i32) -> i32,
    pub get_sample_position: unsafe extern "C" fn(*mut Driver, *mut Words, *mut Words) -> i32,
    pub get_channel_info: unsafe extern "C" fn(*mut Driver, *mut ChannelInfo) -> i32,
    pub create_buffers:
        unsafe extern "C" fn(*mut Driver, *mut BufferInfo, i32, i32, *const Callbacks) -> i32,
    pub dispose_buffers: unsafe extern "C" fn(*mut Driver) -> i32,
    pub control_panel: unsafe extern "C" fn(*mut Driver) -> i32,
    pub future: unsafe extern "C" fn(*mut Driver, i32, *mut c_void) -> i32,
    pub output_ready: unsafe extern "C" fn(*mut Driver) -> i32,
}

#[repr(C)]
pub(crate) struct ClockSource {
    pub index: i32,
    pub channel: i32,
    pub group: i32,
    pub current: i32,
    pub name: [u8; 32],
}

#[repr(C)]
pub(crate) struct ChannelInfo {
    pub channel: i32,
    pub input: i32,
    pub active: i32,
    pub group: i32,
    pub sample_type: i32,
    pub name: [u8; 32],
}

#[repr(C, packed(4))]
pub(crate) struct BufferInfo {
    pub input: i32,
    pub channel: i32,
    pub buffers: [*mut c_void; 2],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub(crate) struct Callbacks {
    pub buffer_switch: Option<unsafe extern "C" fn(i32, i32)>,
    pub rate_change: Option<unsafe extern "C" fn(f64)>,
    pub message: Option<unsafe extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32>,
    pub time_info: Option<unsafe extern "C" fn(*mut Time, i32, i32) -> *mut Time>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Words {
    pub hi: u32,
    pub lo: u32,
}

impl From<u64> for Words {
    fn from(value: u64) -> Self {
        Self {
            hi: (value >> 32) as u32,
            lo: value as u32,
        }
    }
}

#[repr(C, packed(4))]
pub(crate) struct TimeInfo {
    pub speed: f64,
    pub system_time: Words,
    pub sample_position: Words,
    pub rate: f64,
    pub flags: u32,
    pub reserved: [u8; 12],
}

#[repr(C, packed(4))]
pub(crate) struct TimeCode {
    pub speed: f64,
    pub samples: Words,
    pub flags: u32,
    pub reserved: [u8; 64],
}

#[repr(C, packed(4))]
pub(crate) struct Time {
    pub reserved: [i32; 4],
    pub info: TimeInfo,
    pub code: TimeCode,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};

    assert!(size_of::<Guid>() == 16);
    assert!(size_of::<ClockSource>() == 48);
    assert!(size_of::<ChannelInfo>() == 52);
    assert!(size_of::<BufferInfo>() == 24 && align_of::<BufferInfo>() == 4);
    assert!(size_of::<Callbacks>() == 32 && align_of::<Callbacks>() == 4);
    assert!(size_of::<Time>() == 148 && offset_of!(Time, info) == 16);
    assert!(offset_of!(TimeInfo, sample_position) == 16 && offset_of!(TimeInfo, flags) == 32);
    assert!(size_of::<DriverVtable>() == 24 * 8);
};
