// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Device settings and result codes follow Nota ea4778c2.

#[cfg_attr(
    all(windows, target_pointer_width = "64"),
    path = "audio/asio_windows.rs"
)]
mod asio;
mod config;
pub(crate) mod input_midi;
mod midi;
mod parser;
pub(crate) use midi::poll_input as poll_midi_input;

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::ptr;
use std::sync::Mutex;

use ndms_io::{AudioDeviceInfo, OutputConfig, OutputSettings};

use crate::{NotaEngine, NotaResult, access, change, guarded};

#[derive(Default)]
pub(crate) struct AudioState {
    output_uid: String,
    input_uid: String,
    input_channels: usize,
    #[cfg(all(windows, target_pointer_width = "64"))]
    pub(crate) asio: asio::Settings,
    sample_rate: f64,
    buffer_frames: i32,
    exclusive: bool,
    output: Option<OutputConfig>,
    output_error: String,
    exclusive_fallback: bool,
    silent_fallback: bool,
    device_event: i32,
    midi: midi::MidiState,
}

impl AudioState {
    pub(crate) fn record_input_id(&self) -> Option<&str> {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active.input_id.as_deref();
        }
        (!self.input_uid.is_empty()
            && !self.input_uid.starts_with("asio:")
            && !self.input_uid.starts_with("test:"))
        .then_some(&self.input_uid)
    }

    pub(crate) fn record_latency_frames(&self) -> u32 {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active
                .config
                .input_latency
                .saturating_add(active.config.output_latency);
        }
        0
    }

    pub(crate) fn record_channel_available(&self, index: usize) -> bool {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active
                .config
                .active_inputs
                .get(index)
                .copied()
                .unwrap_or(false);
        }
        let _ = index;
        true
    }

    pub(crate) fn input_count(&self) -> usize {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active.config.input_channels.len();
        }
        self.input_channels
    }

    pub(crate) fn input_name(&self, index: usize) -> Option<String> {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active.config.input_channels.get(index).cloned();
        }
        (index < self.input_channels).then(|| format!("Input {}", index + 1))
    }

    pub(crate) fn probe_inputs(&mut self) -> usize {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if self.asio.active.is_some() {
            return self.input_count();
        }
        self.input_channels = self
            .record_input_id()
            .and_then(|id| ndms_io::InputDevice::select(id).ok())
            .map_or(0, |device| usize::from(device.config().channels));
        self.input_channels
    }

    fn input_latency(&self) -> i32 {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(active) = &self.asio.active {
            return active.config.input_latency.min(i32::MAX as u32) as i32;
        }
        0
    }

    pub(crate) fn push_midi_message_for_test(
        engine: &mut crate::state::Engine,
        source: i32,
        status: i32,
        channel: i32,
        first: i32,
        second: i32,
    ) -> Result<(), NotaResult> {
        input_midi::submit(engine, source, status, channel, first, second)
    }

    pub(crate) fn output_error_empty(&self) -> bool {
        self.output_error.is_empty()
    }

    pub(crate) fn output_settings(&self) -> Result<OutputSettings, NotaResult> {
        let sample_rate = if self.sample_rate == 0.0 {
            None
        } else {
            Some(crate::sample_rate(self.sample_rate)?)
        };
        Ok(OutputSettings {
            device_id: (!self.output_uid.is_empty()).then(|| self.output_uid.clone()),
            buffer_frames: u32::try_from(self.buffer_frames)
                .ok()
                .filter(|&frames| frames > 0),
            sample_rate,
            ..OutputSettings::default()
        })
    }

    pub(crate) fn set_output_state(
        &mut self,
        output: Option<OutputConfig>,
        reason: String,
        exclusive_fallback: bool,
        silent_fallback: bool,
    ) {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if !output
            .as_ref()
            .is_some_and(|config| config.device_id.starts_with("asio:"))
        {
            self.asio.active = None;
        }
        self.output = output;
        self.output_error = reason;
        self.exclusive_fallback = exclusive_fallback;
        self.silent_fallback = silent_fallback;
        self.device_event = 0;
    }
}

struct Device {
    parameters: AudioDeviceInfo,
    uid: CString,
    name: CString,
}

impl Device {
    fn new(parameters: AudioDeviceInfo) -> Option<Self> {
        let uid = CString::new(parameters.id.as_str()).ok()?;
        let name = CString::new(parameters.name.as_str()).ok()?;
        Some(Self {
            parameters,
            uid,
            name,
        })
    }
}

static DEVICES: Mutex<Vec<Device>> = Mutex::new(Vec::new());

thread_local! {
    static TEXT: RefCell<CString> = RefCell::new(CString::default());
}

fn text(value: &str) -> *const c_char {
    TEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot = CString::new(value).unwrap_or_default();
        slot.as_ptr()
    })
}

unsafe fn utf8<'a>(value: *const c_char) -> Result<&'a str, NotaResult> {
    if value.is_null() {
        return Err(NotaResult::InvalidArg);
    }
    unsafe { CStr::from_ptr(value) }
        .to_str()
        .map_err(|_| NotaResult::InvalidArg)
}

fn visible(device: &AudioDeviceInfo, input: bool) -> bool {
    let channels = if input {
        device.input_channels
    } else {
        device.output_channels
    };
    channels.is_some_and(|channels| channels > 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_refresh_devices() {
    guarded((), || {
        #[cfg(all(windows, target_pointer_width = "64"))]
        asio::refresh();
        if let Ok(inventory) = ndms_io::enumerate_audio()
            && let Ok(mut devices) = DEVICES.lock()
        {
            *devices = inventory.into_iter().filter_map(Device::new).collect();
        }
    });
}

fn device_count(input: bool) -> i32 {
    guarded(0, || {
        DEVICES.lock().map_or(0, |devices| {
            devices
                .iter()
                .filter(|device| visible(&device.parameters, input))
                .count() as i32
        })
    })
}

fn device_field(index: i32, input: bool, uid: bool) -> *const c_char {
    guarded(ptr::null(), || {
        let Ok(index) = usize::try_from(index) else {
            return ptr::null();
        };
        let Ok(devices) = DEVICES.lock() else {
            return ptr::null();
        };
        devices
            .iter()
            .filter(|device| visible(&device.parameters, input))
            .nth(index)
            .map_or(ptr::null(), |device| {
                if uid {
                    device.uid.as_ptr()
                } else {
                    device.name.as_ptr()
                }
            })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_device_count() -> i32 {
    device_count(false)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_device_count() -> i32 {
    device_count(true)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_device_uid(index: i32) -> *const c_char {
    device_field(index, false, true)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_device_name(index: i32) -> *const c_char {
    device_field(index, false, false)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_device_uid(index: i32) -> *const c_char {
    device_field(index, true, true)
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_device_name(index: i32) -> *const c_char {
    device_field(index, true, false)
}

unsafe fn set_device(handle: *mut NotaEngine, value: *const c_char, input: bool) -> NotaResult {
    change(handle, |engine| {
        let uid = if value.is_null() {
            ""
        } else {
            unsafe { utf8(value)? }
        };
        let field = if input {
            engine.audio.input_channels = 0;
            &mut engine.audio.input_uid
        } else {
            &mut engine.audio.output_uid
        };
        *field = uid.to_owned();
        Ok(())
    })
}

/// # Safety
/// A non-null UID must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_set_output_device(
    handle: *mut NotaEngine,
    uid: *const c_char,
) -> NotaResult {
    unsafe { set_device(handle, uid, false) }
}

/// # Safety
/// A non-null UID must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_set_input_device(
    handle: *mut NotaEngine,
    uid: *const c_char,
) -> NotaResult {
    unsafe { set_device(handle, uid, true) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_output_device(handle: *const NotaEngine) -> *const c_char {
    access(handle, c"".as_ptr(), c"".as_ptr(), |engine| {
        text(&engine.audio.output_uid)
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_device(handle: *const NotaEngine) -> *const c_char {
    access(handle, c"".as_ptr(), c"".as_ptr(), |engine| {
        text(&engine.audio.input_uid)
    })
}

fn effective_device<'a>(devices: &'a [AudioDeviceInfo], chosen: &str, input: bool) -> &'a str {
    let mut default = "";
    for device in devices.iter().filter(|d| visible(d, input)) {
        if device.id == chosen {
            return &device.id;
        }
        let is_default = if input {
            device.is_default_input
        } else {
            device.is_default_output
        };
        if is_default {
            default = &device.id;
        }
    }
    default
}

unsafe fn effective_uid(handle: *const NotaEngine, out: *mut c_char, cap: i32, input: bool) -> i32 {
    access(handle, 0, 0, |engine| {
        let chosen = if input {
            &engine.audio.input_uid
        } else {
            &engine.audio.output_uid
        };
        // The list published to C callers is a snapshot. A staged device may
        // have disappeared, or this may precede the first explicit refresh.
        let inventory = ndms_io::enumerate_audio().unwrap_or_default();
        let value = effective_device(&inventory, chosen, input).as_bytes();
        if !out.is_null() && cap > 0 {
            let len = value.len().min(cap as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(value.as_ptr(), out.cast(), len);
                out.add(len).write(0);
            }
        }
        value.len().min(i32::MAX as usize) as i32
    })
}

/// # Safety
/// A non-null output must be writable for `cap` bytes when `cap` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_effective_input_uid(
    handle: *const NotaEngine,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    unsafe { effective_uid(handle, out, cap, true) }
}

/// # Safety
/// A non-null output must be writable for `cap` bytes when `cap` is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_effective_output_uid(
    handle: *const NotaEngine,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    unsafe { effective_uid(handle, out, cap, false) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_sample_rate(handle: *mut NotaEngine, rate: f64) -> NotaResult {
    change(handle, |engine| {
        engine.audio.sample_rate = if rate > 0.0 { rate } else { 0.0 };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_buffer_frames(handle: *mut NotaEngine, frames: i32) -> NotaResult {
    change(handle, |engine| {
        engine.audio.buffer_frames = frames.max(0);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_wasapi_exclusive(handle: *mut NotaEngine, on: i32) -> NotaResult {
    change(handle, |engine| {
        engine.audio.exclusive = on != 0;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_apply(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.start_runtime(true)?;
        engine.audio.persist_preferences();
        Ok(())
    })
}

macro_rules! audio_getter {
    ($name:ident, $ty:ty, $default:expr, |$audio:ident| $expr:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(handle: *const NotaEngine) -> $ty {
            access(handle, $default, $default, |engine| {
                let $audio = &engine.audio;
                $expr
            })
        }
    };
}

audio_getter!(nota_audio_sample_rate, f64, 0.0, |audio| audio.sample_rate);
audio_getter!(nota_audio_buffer_frames, i32, 0, |audio| audio
    .buffer_frames);
audio_getter!(nota_audio_wasapi_exclusive, i32, 0, |audio| i32::from(
    audio.exclusive
));
#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_negotiated_sample_rate(handle: *const NotaEngine) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        engine
            .runtime
            .running_config()
            .map_or(0.0, |config| f64::from(config.sample_rate))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_negotiated_buffer_frames(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine
            .runtime
            .running_config()
            .and_then(|config| i32::try_from(config.buffer_frames?).ok())
            .unwrap_or(0)
    })
}

audio_getter!(nota_audio_exclusive_fallback, i32, 0, |audio| i32::from(
    audio.exclusive_fallback
));
audio_getter!(nota_audio_silent_fallback, i32, 0, |audio| i32::from(
    audio.silent_fallback
));
audio_getter!(
    nota_audio_fallback_reason,
    *const c_char,
    c"".as_ptr(),
    |audio| text(&audio.output_error)
);

audio_getter!(nota_audio_input_latency_frames, i32, 0, |audio| audio
    .input_latency());

audio_getter!(nota_audio_output_latency_frames, i32, 0, |audio| audio
    .output
    .as_ref()
    .and_then(|output| i32::try_from(output.latency_frames?).ok())
    .unwrap_or(0));

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_poll_device_event(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        let event = engine.runtime.device_event();
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(driver) = engine.runtime.asio() {
            if driver.driver_sample_rate_changed() {
                engine.audio.sample_rate = 0.0;
            }
            if event == 2 {
                engine.audio.asio.skip_once = true;
            }
        }
        let previous = std::mem::replace(&mut engine.audio.device_event, event);
        if event == previous { 0 } else { event }
    })
}

#[test]
fn effective_device_follows_the_requested_direction_and_current_default() {
    let device = |id: &str, input, output| AudioDeviceInfo {
        id: id.to_owned(),
        name: id.to_owned(),
        is_default_input: input,
        is_default_output: output,
        input_channels: Some(if output { 0 } else { 2 }),
        output_channels: Some(if input { 0 } else { 2 }),
        sample_rate: None,
        buffer_frames: None,
    };
    let devices = [
        device("mic", true, false),
        device("out", false, true),
        device("duplex", false, false),
    ];
    assert_eq!(effective_device(&devices, "out", true), "mic");
    assert_eq!(effective_device(&devices, "absent", false), "out");
    assert_eq!(effective_device(&devices, "", true), "mic");
    assert_eq!(effective_device(&devices, "duplex", true), "duplex");
    assert_eq!(effective_device(&devices[..1], "duplex", true), "mic");
    assert_eq!(effective_device(&devices[..1], "mic", false), "");
}
