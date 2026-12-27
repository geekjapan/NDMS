// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSE.

mod abi;

#[cfg(test)]
mod tests;

use abi::*;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(all(windows, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
compile_error!("The ASIO fixture supports 64-bit x86 and ARM Windows only");

const CHANNELS: usize = 4;
const FRAMES: usize = 128;
const RATE: f64 = 48_000.0;
const CHANGED_RATE: f64 = 44_100.0;
type Pcm = [f32; FRAMES];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Stats {
    pub live_drivers: u32,
    pub init_calls: u32,
    pub successful_inits: u32,
    pub creates: u32,
    pub starts: u32,
    pub stops: u32,
    pub disposals: u32,
    pub switches: [u32; 2],
    pub output_ready_calls: u32,
    pub reset_requests: u32,
    pub reset_acks: u32,
    pub input_mask: u32,
    pub output_mask: u32,
    pub running: u32,
}

enum Request {
    Reset,
    ChangeRate,
}

struct Control {
    stats: Stats,
    fail_init: bool,
    pending: Option<Request>,
    rate: f64,
    outputs: [[Pcm; CHANNELS]; 2],
    valid: [u32; 2],
}

impl Control {
    const EMPTY: Self = Self {
        stats: Stats {
            live_drivers: 0,
            init_calls: 0,
            successful_inits: 0,
            creates: 0,
            starts: 0,
            stops: 0,
            disposals: 0,
            switches: [0; 2],
            output_ready_calls: 0,
            reset_requests: 0,
            reset_acks: 0,
            input_mask: 0,
            output_mask: 0,
            running: 0,
        },
        fail_init: false,
        pending: None,
        rate: RATE,
        outputs: [[[0.0; FRAMES]; CHANNELS]; 2],
        valid: [0; 2],
    };
}

static CONTROL: Mutex<Control> = Mutex::new(Control::EMPTY);

#[unsafe(no_mangle)]
pub extern "C" fn ndms_asio_fixture_reset() -> i32 {
    let mut control = CONTROL.lock().unwrap();
    if control.stats.live_drivers != 0 {
        return 0;
    }
    *control = Control::EMPTY;
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_asio_fixture_fail_init(enabled: i32) {
    CONTROL.lock().unwrap().fail_init = enabled != 0;
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_asio_fixture_request_reset() -> i32 {
    request(Request::Reset)
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_asio_fixture_request_rate() -> i32 {
    request(Request::ChangeRate)
}

fn request(event: Request) -> i32 {
    let mut control = CONTROL.lock().unwrap();
    if control.stats.running == 0 || control.pending.is_some() {
        return 0;
    }
    control.pending = Some(event);
    1
}

/// # Safety
/// A non-null destination must point to writable, aligned stats storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_asio_fixture_snapshot(out: *mut Stats) -> i32 {
    if out.is_null() {
        return 0;
    }
    unsafe { out.write(CONTROL.lock().unwrap().stats) };
    1
}

/// # Safety
/// For valid channel, half and capacity arguments, a non-null pointer must
/// permit writing FRAMES aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_asio_fixture_read_output(
    channel: i32,
    half: i32,
    out: *mut f32,
    capacity: i32,
) -> i32 {
    if !(0..CHANNELS as i32).contains(&channel)
        || !(0..2).contains(&half)
        || out.is_null()
        || capacity < FRAMES as i32
    {
        return 0;
    }
    let control = CONTROL.lock().unwrap();
    let (channel, half) = (channel as usize, half as usize);
    if control.valid[half] & (1 << channel) == 0 {
        return 0;
    }
    unsafe { copy_nonoverlapping(control.outputs[half][channel].as_ptr(), out, FRAMES) };
    FRAMES as i32
}

struct Stream {
    pcm: UnsafeCell<[[Pcm; 2]; CHANNELS * 2]>,
    inputs: u32,
    outputs: u32,
    callbacks: Callbacks,
    running: AtomicBool,
}

// Buffer access is serialized by the ASIO host contract: only the active
// half is shared with the host, synchronously inside its callback.
unsafe impl Sync for Stream {}

impl Stream {
    fn buffer(&self, index: usize, half: usize) -> *mut Pcm {
        unsafe { self.pcm.get().cast::<Pcm>().add(index * 2 + half) }
    }

    fn run(&self, position: &AtomicU64, buffer_switch: unsafe extern "C" fn(i32, i32)) {
        let message = self.callbacks.message;
        let time_info = self.callbacks.time_info.filter(|_| {
            message.is_some_and(|msg| unsafe {
                msg(SUPPORTS_TIME_INFO, 0, null_mut(), null_mut()) == 1
            })
        });
        let mut rate = CONTROL.lock().unwrap().rate;
        let mut frame = 0u64;
        let mut half = 0;
        while self.running.load(Ordering::Acquire) {
            for channel in 0..CHANNELS {
                if self.inputs & (1 << channel) != 0 {
                    let pcm = std::array::from_fn(|i| {
                        let step = (frame as usize + i) % 256;
                        ((channel as i32 + 1) * 128 + step as i32 - 128) as f32 / 1024.0
                    });
                    unsafe { self.buffer(channel, half).write(pcm) };
                }
                if self.outputs & (1 << channel) != 0 {
                    unsafe { self.buffer(channel + CHANNELS, half).write([0.75; FRAMES]) };
                }
            }

            position.store(frame, Ordering::Release);
            if let Some(callback) = time_info {
                let mut time = Time {
                    reserved: [0; 4],
                    info: TimeInfo {
                        speed: 1.0,
                        system_time: sample_time(frame, rate).into(),
                        sample_position: frame.into(),
                        rate,
                        flags: 0xf,
                        reserved: [0; 12],
                    },
                    code: TimeCode {
                        speed: 0.0,
                        samples: 0.into(),
                        flags: 0,
                        reserved: [0; 64],
                    },
                };
                unsafe { callback(&mut time, half as i32, 1) };
            } else {
                unsafe { buffer_switch(half as i32, 1) };
            }

            let pending = {
                let mut control = CONTROL.lock().unwrap();
                for channel in 0..CHANNELS {
                    if self.outputs & (1 << channel) != 0 {
                        control.outputs[half][channel] =
                            unsafe { self.buffer(channel + CHANNELS, half).read() };
                    }
                }
                control.valid[half] = self.outputs;
                control.stats.switches[half] += 1;
                control.pending.take()
            };
            if let Some(Request::ChangeRate) = pending {
                rate = CHANGED_RATE;
                CONTROL.lock().unwrap().rate = rate;
                if let Some(changed) = self.callbacks.rate_change {
                    unsafe { changed(rate) };
                }
            } else if let Some(Request::Reset) = pending {
                let ack = message.is_some_and(|msg| unsafe {
                    msg(RESET_REQUEST, 0, null_mut(), null_mut()) == 1
                });
                let mut control = CONTROL.lock().unwrap();
                control.stats.reset_requests += 1;
                control.stats.reset_acks += u32::from(ack);
            }

            frame += FRAMES as u64;
            half ^= 1;
            if self.running.load(Ordering::Acquire) {
                thread::park_timeout(Duration::from_secs_f64(FRAMES as f64 / rate));
            }
        }
    }
}

fn sample_time(frame: u64, rate: f64) -> u64 {
    (u128::from(frame) * 1_000_000_000 / rate as u128) as u64
}

#[derive(Default)]
struct DriverState {
    initialized: bool,
    stream: Option<Arc<Stream>>,
    worker: Option<JoinHandle<()>>,
}

impl DriverState {
    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            if let Some(stream) = &self.stream {
                stream.running.store(false, Ordering::Release);
            }
            {
                let mut control = CONTROL.lock().unwrap();
                control.stats.running = 0;
                control.pending = None;
            }
            worker.thread().unpark();
            let _ = worker.join();
            CONTROL.lock().unwrap().stats.stops += 1;
        }
    }

    fn dispose(&mut self) -> bool {
        self.stop();
        if self.stream.take().is_some() {
            CONTROL.lock().unwrap().stats.disposals += 1;
            return true;
        }
        false
    }
}

#[repr(C)]
struct Driver {
    vtable: &'static DriverVtable,
    refs: AtomicU32,
    state: Mutex<DriverState>,
    failed_init: AtomicBool,
    position: Arc<AtomicU64>,
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.state.get_mut().unwrap().dispose();
        CONTROL.lock().unwrap().stats.live_drivers -= 1;
    }
}

#[repr(C)]
struct Factory {
    vtable: &'static FactoryVtable,
    refs: AtomicU32,
}

/// # Safety
/// Non-null identifiers must be valid GUIDs and the output must be writable.
/// A successful call transfers one factory reference to the caller.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    class_id: *const Guid,
    interface_id: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write(null_mut()) };
    if class_id.is_null() || interface_id.is_null() {
        return E_POINTER;
    }
    if unsafe { *class_id } != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if !matches!(unsafe { *interface_id }, IUNKNOWN | ICLASS_FACTORY) {
        return E_NOINTERFACE;
    }
    let factory = Box::new(Factory {
        vtable: &FACTORY_VTABLE,
        refs: AtomicU32::new(1),
    });
    unsafe { out.write(Box::into_raw(factory).cast()) };
    COM_OK
}

unsafe extern "system" fn factory_query(
    this: *mut Factory,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    unsafe { query(this.cast(), iid, out, &(*this).refs, ICLASS_FACTORY) }
}

unsafe extern "system" fn driver_query(
    this: *mut Driver,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    unsafe { query(this.cast(), iid, out, &(*this).refs, CLSID) }
}

unsafe fn query(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
    refs: &AtomicU32,
    supported: Guid,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write(null_mut()) };
    if iid.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *iid };
    if iid != IUNKNOWN && iid != supported {
        return E_NOINTERFACE;
    }
    refs.fetch_add(1, Ordering::Relaxed);
    unsafe { out.write(this) };
    COM_OK
}

unsafe extern "system" fn factory_add_ref(this: *mut Factory) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn driver_add_ref(this: *mut Driver) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn factory_release(this: *mut Factory) -> u32 {
    let remaining = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1 };
    if remaining == 0 {
        unsafe { drop(Box::from_raw(this)) };
    }
    remaining
}

unsafe extern "system" fn driver_release(this: *mut Driver) -> u32 {
    let remaining = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1 };
    if remaining == 0 {
        unsafe { drop(Box::from_raw(this)) };
    }
    remaining
}

unsafe extern "system" fn create_instance(
    _: *mut Factory,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { out.write(null_mut()) };
    if iid.is_null() {
        return E_POINTER;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if !matches!(unsafe { *iid }, IUNKNOWN | CLSID) {
        return E_NOINTERFACE;
    }
    {
        let mut control = CONTROL.lock().unwrap();
        if control.stats.live_drivers != 0 {
            return E_FAIL;
        }
        control.stats.live_drivers = 1;
    }
    let driver = Box::new(Driver {
        vtable: &DRIVER_VTABLE,
        refs: AtomicU32::new(1),
        state: Mutex::default(),
        failed_init: AtomicBool::new(false),
        position: Arc::new(AtomicU64::new(0)),
    });
    unsafe { out.write(Box::into_raw(driver).cast()) };
    COM_OK
}

unsafe extern "system" fn lock_server(_: *mut Factory, _: i32) -> i32 {
    E_NOTIMPL
}

static FACTORY_VTABLE: FactoryVtable = FactoryVtable {
    unknown: Unknown {
        query_interface: factory_query,
        add_ref: factory_add_ref,
        release: factory_release,
    },
    create_instance,
    lock_server,
};

unsafe extern "C" fn init(this: *mut Driver, _: *mut c_void) -> i32 {
    let driver = unsafe { &*this };
    let mut state = driver.state.lock().unwrap();
    let mut control = CONTROL.lock().unwrap();
    control.stats.init_calls += 1;
    driver
        .failed_init
        .store(control.fail_init, Ordering::Release);
    if control.fail_init {
        return 0;
    }
    control.stats.successful_inits += 1;
    state.initialized = true;
    1
}

unsafe extern "C" fn get_driver_name(_: *mut Driver, name: *mut u8) {
    unsafe { write_name(name, b"NDMS Synthetic ASIO\0") };
}

unsafe extern "C" fn get_driver_version(_: *mut Driver) -> i32 {
    1
}

unsafe extern "C" fn get_error_message(this: *mut Driver, out: *mut u8) {
    let failed = unsafe { (*this).failed_init.load(Ordering::Acquire) };
    let message: &[u8] = if failed {
        b"synthetic init failure\0"
    } else {
        b"\0"
    };
    unsafe { write_name(out, message) };
}

unsafe fn write_name(out: *mut u8, text: &[u8]) {
    if !out.is_null() {
        unsafe { copy_nonoverlapping(text.as_ptr(), out, text.len()) };
    }
}

unsafe extern "C" fn start(this: *mut Driver) -> i32 {
    let driver = unsafe { &*this };
    let mut state = driver.state.lock().unwrap();
    if state.worker.is_some() {
        return INVALID_MODE;
    }
    let Some(stream) = state.stream.clone() else {
        return INVALID_MODE;
    };
    let Some(callback) = stream.callbacks.buffer_switch else {
        return INVALID_MODE;
    };
    let position = driver.position.clone();
    stream.running.store(true, Ordering::Release);
    position.store(0, Ordering::Release);
    let mut control = CONTROL.lock().unwrap();
    match thread::Builder::new().spawn(move || stream.run(&position, callback)) {
        Ok(worker) => {
            state.worker = Some(worker);
            control.stats.starts += 1;
            control.stats.running = 1;
            OK
        }
        Err(_) => {
            if let Some(stream) = &state.stream {
                stream.running.store(false, Ordering::Release);
            }
            HW_MALFUNCTION
        }
    }
}

unsafe extern "C" fn stop(this: *mut Driver) -> i32 {
    unsafe { (*this).state.lock().unwrap().stop() };
    OK
}

unsafe extern "C" fn get_channels(_: *mut Driver, inputs: *mut i32, outputs: *mut i32) -> i32 {
    if inputs.is_null() || outputs.is_null() {
        return INVALID_PARAMETER;
    }
    unsafe {
        inputs.write(CHANNELS as i32);
        outputs.write(CHANNELS as i32);
    }
    OK
}

unsafe extern "C" fn get_latencies(_: *mut Driver, input: *mut i32, output: *mut i32) -> i32 {
    if input.is_null() || output.is_null() {
        return INVALID_PARAMETER;
    }
    unsafe {
        input.write(FRAMES as i32);
        output.write(2 * FRAMES as i32);
    }
    OK
}

unsafe extern "C" fn get_buffer_size(
    _: *mut Driver,
    min: *mut i32,
    max: *mut i32,
    preferred: *mut i32,
    granularity: *mut i32,
) -> i32 {
    if min.is_null() || max.is_null() || preferred.is_null() || granularity.is_null() {
        return INVALID_PARAMETER;
    }
    unsafe {
        min.write(FRAMES as i32);
        max.write(FRAMES as i32);
        preferred.write(FRAMES as i32);
        granularity.write(0);
    }
    OK
}

unsafe extern "C" fn check_rate(_: *mut Driver, rate: f64) -> i32 {
    if rate == CONTROL.lock().unwrap().rate {
        OK
    } else {
        NO_CLOCK
    }
}

unsafe extern "C" fn get_sample_rate(_: *mut Driver, out: *mut f64) -> i32 {
    if out.is_null() {
        return INVALID_PARAMETER;
    }
    unsafe { out.write(CONTROL.lock().unwrap().rate) };
    OK
}

unsafe extern "C" fn get_clock_sources(
    _: *mut Driver,
    clocks: *mut ClockSource,
    count: *mut i32,
) -> i32 {
    if clocks.is_null() || count.is_null() || unsafe { count.read() } < 1 {
        return INVALID_PARAMETER;
    }
    let mut name = [0; 32];
    name[..9].copy_from_slice(b"Synthetic");
    unsafe {
        clocks.write(ClockSource {
            index: 0,
            channel: -1,
            group: -1,
            current: 1,
            name,
        });
        count.write(1);
    }
    OK
}

unsafe extern "C" fn set_clock_source(_: *mut Driver, index: i32) -> i32 {
    if index == 0 { OK } else { INVALID_PARAMETER }
}

unsafe extern "C" fn get_sample_position(
    this: *mut Driver,
    pos: *mut Words,
    stamp: *mut Words,
) -> i32 {
    if pos.is_null() || stamp.is_null() {
        return INVALID_PARAMETER;
    }
    let position = unsafe { (*this).position.load(Ordering::Acquire) };
    unsafe {
        pos.write(position.into());
        stamp.write(sample_time(position, CONTROL.lock().unwrap().rate).into());
    }
    OK
}

unsafe extern "C" fn get_channel_info(_: *mut Driver, out: *mut ChannelInfo) -> i32 {
    let Some(out) = (unsafe { out.as_mut() }) else {
        return INVALID_PARAMETER;
    };
    if !(0..CHANNELS as i32).contains(&out.channel) {
        return INVALID_PARAMETER;
    }
    out.active = 1;
    out.group = 0;
    out.sample_type = FLOAT32_LE;
    out.name.fill(0);
    let prefix = if out.input != 0 {
        b"In " as &[u8]
    } else {
        b"Out "
    };
    out.name[..prefix.len()].copy_from_slice(prefix);
    out.name[prefix.len()] = b'1' + out.channel as u8;
    OK
}

unsafe extern "C" fn create_buffers(
    this: *mut Driver,
    buffers: *mut BufferInfo,
    count: i32,
    frames: i32,
    callbacks: *const Callbacks,
) -> i32 {
    if buffers.is_null()
        || callbacks.is_null()
        || !(1..=2 * CHANNELS as i32).contains(&count)
        || frames != FRAMES as i32
    {
        return INVALID_PARAMETER;
    }
    let callbacks = unsafe { callbacks.read() };
    let buffer_switch = callbacks.buffer_switch;
    if buffer_switch.is_none() {
        return INVALID_PARAMETER;
    }
    let mut state = unsafe { (*this).state.lock().unwrap() };
    if !state.initialized || state.stream.is_some() {
        return INVALID_MODE;
    }
    let buffers = unsafe { std::slice::from_raw_parts_mut(buffers, count as usize) };
    let (mut inputs, mut outputs) = (0, 0);
    for buffer in &*buffers {
        if !(0..CHANNELS as i32).contains(&buffer.channel) || !matches!(buffer.input, 0 | 1) {
            return INVALID_PARAMETER;
        }
        let mask = if buffer.input != 0 {
            &mut inputs
        } else {
            &mut outputs
        };
        let bit = 1 << buffer.channel;
        if *mask & bit != 0 {
            return INVALID_PARAMETER;
        }
        *mask |= bit;
    }

    let stream = Arc::new(Stream {
        pcm: UnsafeCell::new([[[0.0; FRAMES]; 2]; CHANNELS * 2]),
        inputs,
        outputs,
        callbacks,
        running: AtomicBool::new(false),
    });
    for buffer in buffers {
        let base = if buffer.input != 0 { 0 } else { CHANNELS };
        let index = base + buffer.channel as usize;
        buffer.buffers = [
            stream.buffer(index, 0).cast(),
            stream.buffer(index, 1).cast(),
        ];
    }
    state.stream = Some(stream);
    let mut control = CONTROL.lock().unwrap();
    control.valid = [0; 2];
    control.stats.creates += 1;
    control.stats.input_mask = inputs;
    control.stats.output_mask = outputs;
    OK
}

unsafe extern "C" fn dispose_buffers(this: *mut Driver) -> i32 {
    if unsafe { (*this).state.lock().unwrap().dispose() } {
        OK
    } else {
        INVALID_MODE
    }
}

unsafe extern "C" fn control_panel(_: *mut Driver) -> i32 {
    NOT_PRESENT
}

unsafe extern "C" fn future(_: *mut Driver, _: i32, _: *mut c_void) -> i32 {
    INVALID_PARAMETER
}

unsafe extern "C" fn output_ready(_: *mut Driver) -> i32 {
    let mut control = CONTROL.lock().unwrap();
    control.stats.output_ready_calls += control.stats.running;
    OK
}

static DRIVER_VTABLE: DriverVtable = DriverVtable {
    unknown: Unknown {
        query_interface: driver_query,
        add_ref: driver_add_ref,
        release: driver_release,
    },
    init,
    get_driver_name,
    get_driver_version,
    get_error_message,
    start,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate: check_rate,
    get_sample_rate,
    set_sample_rate: check_rate,
    get_clock_sources,
    set_clock_source,
    get_sample_position,
    get_channel_info,
    create_buffers,
    dispose_buffers,
    control_panel,
    future,
    output_ready,
};
