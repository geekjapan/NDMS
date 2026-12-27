// SPDX-License-Identifier: AGPL-3.0-only
// The native ASIO driver ABI is available only on 64-bit Windows.

use std::ffi::c_char;
use std::ptr;

use crate::{NotaEngine, NotaResult, change};

// The ABI uses zero for every native backend other than ASIO, including when
// playback is stopped. The pinned implementation ignores ASIO staging on
// builds without that backend.
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_system(_engine: *const NotaEngine) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_active_system(_engine: *const NotaEngine) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_system(engine: *mut NotaEngine, _system: i32) -> NotaResult {
    change(engine, |_| Ok(()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_available() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_count() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_id(_index: i32) -> *const c_char {
    ptr::null()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_name(_index: i32) -> *const c_char {
    ptr::null()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_asio_driver(
    engine: *mut NotaEngine,
    _driver: *const c_char,
) -> NotaResult {
    change(engine, |_| Ok(()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver(_engine: *const NotaEngine) -> *const c_char {
    c"".as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_channel_count(_engine: *const NotaEngine, _input: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_channel_name(
    _engine: *const NotaEngine,
    _input: i32,
    _index: i32,
) -> *const c_char {
    ptr::null()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_asio_pair(
    engine: *mut NotaEngine,
    _input: i32,
    first_channel: i32,
) -> NotaResult {
    change(engine, |_| {
        if first_channel < 0 {
            return Err(NotaResult::InvalidArg);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_pair(_engine: *const NotaEngine, _input: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_open_control_panel(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |_| Err(NotaResult::AudioDevice))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_panel_open(_engine: *const NotaEngine) -> i32 {
    0
}
