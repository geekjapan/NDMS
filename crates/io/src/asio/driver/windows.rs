// SPDX-License-Identifier: AGPL-3.0-only
// Windows driver discovery/control follow Nota's AsioDriverList_win.cpp and
// ComAsioDriver_win.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    HANDLE, HWND, WAIT_FAILED,
};
use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WS_POPUP,
};
use windows_sys::core::{GUID, w};

use super::abi::{Buffer, Callbacks, ChannelInfo, Interface, OK, Time, Vtable};
use super::session::{
    CALL_TIMEOUT, Channel, Device, FAILED, OutputReady, PANEL_FAILED, Route, Session, valid_rate,
};
use super::{DriverConfig, DriverInfo, Render};

const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
static IN_USE: AtomicBool = AtomicBool::new(false);
static ABANDONED: AtomicBool = AtomicBool::new(false);
pub(super) static ROUTE: Route = Route::new();

fn system_error(operation: &str) -> String {
    format!("{operation}: {}", std::io::Error::last_os_error())
}

struct Key(HKEY);

impl Key {
    fn open(root: HKEY, name: *const u16) -> Result<Self, u32> {
        let mut key = null_mut();
        let result = unsafe { RegOpenKeyExW(root, name, 0, KEY_READ, &mut key) };
        if result == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(result)
        }
    }

    fn value(&self, name: *const u16) -> Option<String> {
        let mut bytes = 0;
        let get = |data: *mut c_void, bytes: &mut u32| unsafe {
            RegGetValueW(self.0, null(), name, RRF_RT_REG_SZ, null_mut(), data, bytes)
        };
        if get(null_mut(), &mut bytes) != ERROR_SUCCESS || !(2..=65_536).contains(&bytes) {
            return None;
        }
        // RegGetValueW can append a terminator when the registry value omitted it.
        let mut value = vec![0u16; bytes.div_ceil(2) as usize + 1];
        bytes = (value.len() * 2) as u32;
        if get(value.as_mut_ptr().cast(), &mut bytes) != ERROR_SUCCESS {
            return None;
        }
        let end = value
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(value.len());
        Some(String::from_utf16_lossy(&value[..end]))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

struct Registration {
    id: String,
    key_name: String,
    name: String,
    clsid: GUID,
}

fn parse_clsid(id: &str) -> Option<GUID> {
    let id = id.strip_prefix('{')?.strip_suffix('}')?;
    if id.len() != 36 || ![8, 13, 18, 23].iter().all(|&i| id.as_bytes()[i] == b'-') {
        return None;
    }
    let id = id.replace('-', "");
    (id.len() == 32 && id.as_bytes().iter().all(u8::is_ascii_hexdigit))
        .then(|| u128::from_str_radix(&id, 16).ok().map(GUID::from_u128))
        .flatten()
}

fn registrations() -> Result<Vec<Registration>, String> {
    let root = match Key::open(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\ASIO")) {
        Ok(key) => key,
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => return Ok(Vec::new()),
        Err(error) => return Err(format!("ASIO registry open failed ({error})")),
    };
    let mut drivers = Vec::new();
    let mut seen = HashMap::<String, usize>::new();
    for index in 0..u32::MAX {
        let mut key_name = [0u16; 256];
        let mut len = key_name.len() as u32;
        let result = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                key_name.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if result == ERROR_NO_MORE_ITEMS {
            break;
        }
        if result != ERROR_SUCCESS {
            return Err(format!("ASIO registry enumeration failed ({result})"));
        }
        let Ok(key) = Key::open(root.0, key_name.as_ptr()) else {
            continue;
        };
        let Some(id) = key.value(w!("CLSID")) else {
            continue;
        };
        let Some(clsid) = parse_clsid(&id) else {
            continue;
        };
        let key_name = String::from_utf16_lossy(&key_name[..len as usize]);
        let mut name = key
            .value(w!("Description"))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| key_name.clone());
        let count = seen.entry(name.clone()).or_default();
        *count += 1;
        if *count > 1 {
            name = format!("{name} ({count})");
        }
        drivers.push(Registration {
            id,
            key_name,
            name,
            clsid,
        });
    }
    Ok(drivers)
}

pub(super) fn enumerate() -> Result<Vec<DriverInfo>, String> {
    Ok(registrations()?
        .into_iter()
        .map(|entry| DriverInfo {
            id: entry.id,
            key: entry.key_name,
            name: entry.name,
        })
        .collect())
}

fn find_registration(id: &str) -> Result<Registration, String> {
    let drivers = registrations()?;
    let selected = if id.is_empty() {
        drivers.into_iter().next()
    } else if let Some(index) = drivers
        .iter()
        .position(|entry| entry.id.eq_ignore_ascii_case(id))
    {
        drivers.into_iter().nth(index)
    } else {
        drivers
            .into_iter()
            .find(|entry| entry.key_name == id || entry.name == id)
    };
    selected.ok_or_else(|| "ASIO driver is not installed".into())
}

struct Apartment {
    window: HWND,
}

impl Apartment {
    fn new() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        if hr < 0 {
            return Err(format!(
                "ASIO COM initialization failed (0x{:08X})",
                hr as u32
            ));
        }
        let apartment = Self {
            window: unsafe {
                CreateWindowExW(
                    0,
                    w!("STATIC"),
                    w!("NDMS ASIO"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            },
        };
        if apartment.window.is_null() {
            return Err(system_error("ASIO host window creation failed"));
        }
        Ok(apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            if !self.window.is_null() {
                DestroyWindow(self.window);
            }
            CoUninitialize();
        }
    }
}

struct Native {
    interface: NonNull<Interface>,
    callbacks: Box<UnsafeCell<Callbacks>>,
}

impl Native {
    fn open(apartment: &Apartment, clsid: GUID) -> Result<Self, String> {
        let mut instance = null_mut();
        // IASIO exposes its custom vtable under the driver's CLSID.
        let hr = unsafe {
            CoCreateInstance(
                &clsid,
                null_mut(),
                CLSCTX_INPROC_SERVER,
                &clsid,
                &mut instance,
            )
        };
        if hr < 0 {
            return Err(format!("ASIO driver load failed (0x{:08X})", hr as u32));
        }
        let native = Self {
            interface: NonNull::new(instance.cast()).ok_or("ASIO driver returned no interface")?,
            callbacks: Box::new(UnsafeCell::new(Callbacks {
                buffer_switch: on_buffer_switch,
                sample_rate_changed: on_sample_rate_changed,
                message: on_message,
                buffer_switch_with_time: on_buffer_switch_with_time,
            })),
        };
        if unsafe { (native.vtable().init)(native.interface.as_ptr(), apartment.window) } == 0 {
            return Err(native.error("driver initialization", None));
        }
        Ok(native)
    }

    fn vtable(&self) -> &Vtable {
        unsafe { &*(*self.interface.as_ptr()).vtable }
    }

    fn error(&self, operation: &str, status: Option<i32>) -> String {
        let mut message = [0u8; 256];
        unsafe { (self.vtable().error)(self.interface.as_ptr(), message.as_mut_ptr()) };
        let message = ansi(&message);
        let status = status
            .map(|status| format!(" ({status})"))
            .unwrap_or_default();
        if message.is_empty() {
            format!("ASIO {operation} failed{status}")
        } else {
            format!("ASIO {operation} failed{status}: {message}")
        }
    }

    fn check(&self, operation: &str, code: i32) -> Result<(), String> {
        if code == OK {
            Ok(())
        } else {
            Err(self.error(operation, Some(code)))
        }
    }

    fn call(
        &self,
        operation: &str,
        function: unsafe extern "system" fn(*mut Interface) -> i32,
    ) -> Result<(), String> {
        self.check(operation, unsafe { function(self.interface.as_ptr()) })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe { (self.vtable().release)(self.interface.as_ptr()) };
    }
}

impl Device for Native {
    fn name(&self) -> String {
        let mut name = [0u8; 128];
        unsafe { (self.vtable().name)(self.interface.as_ptr(), name.as_mut_ptr()) };
        ansi(&name)
    }

    fn channels(&self) -> Result<(i32, i32), String> {
        let (mut inputs, mut outputs) = (0, 0);
        self.check("channel count", unsafe {
            (self.vtable().channels)(self.interface.as_ptr(), &mut inputs, &mut outputs)
        })?;
        Ok((inputs, outputs))
    }

    fn rate(&self) -> Option<f64> {
        let mut rate = 0.0;
        let code = unsafe { (self.vtable().rate)(self.interface.as_ptr(), &mut rate) };
        (code == OK).then_some(rate)
    }

    fn set_rate(&self, rate: f64) -> bool {
        let ptr = self.interface.as_ptr();
        unsafe {
            (self.vtable().can_rate)(ptr, rate) == OK && (self.vtable().set_rate)(ptr, rate) == OK
        }
    }

    fn buffer_size(&self) -> Result<(i32, i32, i32), String> {
        let (mut min, mut max, mut preferred, mut granularity) = (0, 0, 0, 0);
        self.check("buffer size", unsafe {
            (self.vtable().buffer_size)(
                self.interface.as_ptr(),
                &mut min,
                &mut max,
                &mut preferred,
                &mut granularity,
            )
        })?;
        Ok((min, max, preferred))
    }

    fn channel(&self, input: bool, index: i32) -> Result<Channel, String> {
        let mut info = ChannelInfo {
            channel: index,
            input: i32::from(input),
            active: 0,
            group: 0,
            format: -1,
            name: [0; 32],
        };
        self.check("channel metadata", unsafe {
            (self.vtable().channel_info)(self.interface.as_ptr(), &mut info)
        })?;
        Ok(Channel {
            name: ansi(&info.name),
            format: info.format,
        })
    }

    fn create_buffers(&self, buffers: &mut [Buffer], frames: i32) -> Result<(), String> {
        let callbacks = self.callbacks.get();
        self.check("buffer creation", unsafe {
            (self.vtable().create_buffers)(
                self.interface.as_ptr(),
                buffers.as_mut_ptr(),
                buffers.len() as i32,
                frames,
                callbacks,
            )
        })
    }

    fn latencies(&self) -> (u32, u32) {
        let (mut input, mut output) = (0, 0);
        let status =
            unsafe { (self.vtable().latencies)(self.interface.as_ptr(), &mut input, &mut output) };
        if status == OK {
            (input.max(0) as u32, output.max(0) as u32)
        } else {
            (0, 0)
        }
    }

    fn output_ready(&self) -> Option<OutputReady> {
        unsafe fn ready(device: *mut c_void) {
            let device = device.cast::<Interface>();
            unsafe { ((*(*device).vtable).output_ready)(device) };
        }
        let device = self.interface.as_ptr();
        (unsafe { (self.vtable().output_ready)(device) } == OK).then_some(OutputReady {
            device: device.cast(),
            call: ready,
        })
    }

    fn start(&self) -> Result<(), String> {
        self.call("start", self.vtable().start)
    }

    fn stop(&self) -> Result<(), String> {
        self.call("stop", self.vtable().stop)
    }

    fn dispose_buffers(&self) -> Result<(), String> {
        self.call("buffer disposal", self.vtable().dispose_buffers)
    }

    fn control_panel(&self) -> Result<(), String> {
        self.call("control panel", self.vtable().control_panel)
    }
}

fn ansi(bytes: &[u8]) -> String {
    let bytes = &bytes[..bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len())];
    if bytes.is_empty() {
        return String::new();
    }
    let mut wide = vec![0u16; bytes.len()];
    let len = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide.len() as i32,
        )
    };
    if len > 0 {
        String::from_utf16_lossy(&wide[..len as usize])
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

extern "C" fn on_buffer_switch(half: i32, _direct: i32) {
    ROUTE.switch(half, || None);
}

unsafe extern "C" fn on_buffer_switch_with_time(
    time: *mut Time,
    half: i32,
    _direct: i32,
) -> *mut Time {
    ROUTE.switch(half, || {
        if time.is_null() || unsafe { (&raw const (*time).flags).read_unaligned() } & 2 == 0 {
            return None;
        }
        let counter = unsafe { (&raw const (*time).position).read_unaligned() };
        let position = ((u64::from(counter.high) << 32) | u64::from(counter.low)) as i64;
        (position >= 0).then_some(position)
    });
    time
}

extern "C" fn on_sample_rate_changed(rate: f64) {
    ROUTE.rate_changed(rate);
}

extern "C" fn on_message(
    selector: i32,
    value: i32,
    _message: *mut c_void,
    _option: *mut f64,
) -> i32 {
    ROUTE.message(selector, value)
}

struct Wake(HANDLE);

// The process-wide event handle is valid until the last owning Arc drops.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

impl Wake {
    fn new() -> Result<Self, String> {
        let event = unsafe { CreateEventW(null(), 0, 0, null()) };
        if event.is_null() {
            Err(system_error("ASIO control wake creation failed"))
        } else {
            Ok(Self(event))
        }
    }

    fn signal(&self) {
        unsafe { SetEvent(self.0) };
    }

    fn wait(&self) -> bool {
        unsafe {
            MsgWaitForMultipleObjectsEx(1, &self.0, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                != WAIT_FAILED
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

enum Command {
    Start(Render, SyncSender<Result<(), String>>),
    Stop(SyncSender<Result<(), String>>),
    ReadRate(SyncSender<Result<Option<u32>, String>>),
    Panel,
}

struct Shared {
    wake: Wake,
    closing: AtomicBool,
    panel: AtomicBool,
}

impl Shared {
    fn abandon(&self) {
        ABANDONED.store(true, Release);
        ROUTE.notify(FAILED);
        ROUTE.disable();
        self.closing.store(true, Release);
        self.wake.signal();
    }
}

struct Reservation;

impl Reservation {
    fn take() -> Result<Self, String> {
        if IN_USE
            .compare_exchange(false, true, AcqRel, Acquire)
            .is_err()
        {
            return Err("An ASIO driver session is already open".into());
        }
        let reservation = Self;
        if ABANDONED.load(Acquire) {
            return Err(
                "An earlier ASIO driver stopped responding. Restart NDMS to use ASIO again.".into(),
            );
        }
        Ok(reservation)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        IN_USE.store(false, Release);
    }
}

pub(super) struct Control {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    panel_dispatch: Mutex<()>,
    exited: Receiver<()>,
    thread: Option<JoinHandle<()>>,
    _reservation: Reservation,
}

impl Control {
    pub(super) fn open(
        id: &str,
        rate: Option<u32>,
        input_pair: u16,
        output_pair: u16,
    ) -> Result<(Self, DriverConfig), String> {
        let registration = find_registration(id)?;
        let reservation = Reservation::take()?;
        let shared = Arc::new(Shared {
            wake: Wake::new()?,
            closing: AtomicBool::new(false),
            panel: AtomicBool::new(false),
        });
        let (commands, receive) = mpsc::channel();
        let (initialized, ready) = mpsc::sync_channel(1);
        let (exit, exited) = mpsc::sync_channel(1);
        ROUTE.reset();
        let worker_shared = shared.clone();
        let thread = thread::Builder::new()
            .name("ndms-asio-control".into())
            .spawn(move || {
                run(
                    registration,
                    &worker_shared,
                    receive,
                    initialized,
                    rate,
                    input_pair,
                    output_pair,
                );
                let _ = exit.send(());
            })
            .map_err(|error| format!("ASIO control thread creation failed: {error}"))?;
        let control = Self {
            shared,
            commands,
            panel_dispatch: Mutex::new(()),
            exited,
            thread: Some(thread),
            _reservation: reservation,
        };
        let config = control.wait(&ready, LOAD_TIMEOUT, "open")?;
        Ok((control, config))
    }

    fn send(&self, command: Command) -> Result<(), String> {
        if self.shared.closing.load(Acquire) {
            return Err("ASIO control thread is closed".into());
        }
        self.commands
            .send(command)
            .map_err(|_| "ASIO control thread disconnected")?;
        self.shared.wake.signal();
        Ok(())
    }

    fn wait<T>(
        &self,
        reply: &Receiver<Result<T, String>>,
        timeout: Duration,
        operation: &str,
    ) -> Result<T, String> {
        match reply.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.shared.abandon();
                Err(format!("ASIO {operation} timed out"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.shared.abandon();
                Err(format!(
                    "ASIO control thread disconnected during {operation}"
                ))
            }
        }
    }

    pub(super) fn start(&self, render: Render) -> Result<(), String> {
        let (send, reply) = mpsc::sync_channel(1);
        self.send(Command::Start(render, send))?;
        self.wait(&reply, LOAD_TIMEOUT, "start")
    }

    pub(super) fn stop(&self) -> Result<(), String> {
        ROUTE.close();
        let (send, reply) = mpsc::sync_channel(1);
        self.send(Command::Stop(send))?;
        self.wait(&reply, CALL_TIMEOUT, "stop")
    }

    pub(super) fn panel_open(&self) -> bool {
        self.shared.panel.load(Acquire)
    }

    pub(super) fn input_problem(
        &self,
    ) -> impl Fn() -> Option<crate::InputProblem> + Send + Sync + use<> {
        let shared = self.shared.clone();
        move || {
            ROUTE.check_watchdog(Instant::now(), shared.panel.load(Acquire));
            match ROUTE.faults() {
                faults if faults & FAILED != 0 => Some(crate::InputProblem::DeviceUnavailable),
                0 => None,
                _ => Some(crate::InputProblem::StreamInvalidated),
            }
        }
    }

    pub(super) fn current_rate(&self) -> Result<Option<u32>, String> {
        let (send, reply) = mpsc::sync_channel(1);
        {
            let _dispatch = self.panel_dispatch.lock().unwrap();
            if self.panel_open() {
                return Ok(None);
            }
            self.send(Command::ReadRate(send))?;
        }
        self.wait(&reply, CALL_TIMEOUT, "sample rate query")
    }

    pub(super) fn control_panel(&self) -> Result<(), String> {
        let _dispatch = self.panel_dispatch.lock().unwrap();
        if self.shared.panel.swap(true, AcqRel) {
            return Ok(());
        }
        if let Err(error) = self.send(Command::Panel) {
            self.shared.panel.store(false, Release);
            return Err(error);
        }
        Ok(())
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        ROUTE.disable();
        let already_closing = self.shared.closing.swap(true, AcqRel);
        self.shared.wake.signal();
        if !already_closing {
            match self.exited.recv_timeout(CALL_TIMEOUT) {
                Ok(()) => {
                    if let Some(thread) = self.thread.take() {
                        let _ = thread.join();
                    }
                }
                Err(_) => self.shared.abandon(),
            }
        }
    }
}

fn run(
    registration: Registration,
    shared: &Shared,
    receive: Receiver<Command>,
    initialized: SyncSender<Result<DriverConfig, String>>,
    rate: Option<u32>,
    input_pair: u16,
    output_pair: u16,
) {
    let apartment = match Apartment::new() {
        Ok(apartment) => apartment,
        Err(error) => {
            let _ = initialized.send(Err(error));
            return;
        }
    };
    let device = match Native::open(&apartment, registration.clsid) {
        Ok(device) => device,
        Err(error) => {
            let _ = initialized.send(Err(error));
            return;
        }
    };
    let mut session = Session::new(device, &ROUTE);
    if !shared.closing.load(Acquire) {
        ROUTE.allow_messages(true);
    }
    let prepared = session
        .prepare(rate, input_pair, output_pair)
        .map(|mut config| {
            if config.driver_name.is_empty() {
                config.driver_name = registration.name;
            }
            config
        });
    let usable = prepared.is_ok();
    let delivered = initialized.send(prepared).is_ok();
    let quiesced = if usable && delivered {
        drive(&mut session, shared, &receive)
    } else {
        true
    };
    if !quiesced || session.shutdown().is_err() {
        shared.abandon();
        // An uncooperative driver may still own the callback buffers or be
        // executing in them. Retain its instance and apartment until exit.
        std::mem::forget(session);
        std::mem::forget(apartment);
        loop {
            thread::park()
        }
    }
}

fn drive(session: &mut Session<'_, Native>, shared: &Shared, receive: &Receiver<Command>) -> bool {
    while !shared.closing.load(Acquire) {
        match receive.try_recv() {
            Ok(Command::Start(render, reply)) => {
                let result = session.start(render);
                if result.is_err() && session.stop().is_err() {
                    shared.abandon();
                    let _ = reply.send(result);
                    return false;
                }
                let _ = reply.send(result);
            }
            Ok(Command::Stop(reply)) => {
                let result = session.stop();
                let stopped = result.is_ok();
                let _ = reply.send(result);
                if !stopped {
                    return false;
                }
            }
            Ok(Command::ReadRate(reply)) => {
                let _ = reply.send(Ok(session.device.rate().and_then(valid_rate)));
            }
            Ok(Command::Panel) => {
                if session.device.control_panel().is_err() {
                    ROUTE.notify(PANEL_FAILED);
                }
                shared.panel.store(false, Release);
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {
                if !shared.wake.wait() {
                    ROUTE.notify(FAILED);
                    break;
                }
            }
        }
        let mut message = MSG::default();
        // Bound each batch so incoming window messages cannot starve teardown.
        for _ in 0..256 {
            if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                break;
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    true
}
