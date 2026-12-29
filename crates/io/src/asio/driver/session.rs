// SPDX-License-Identifier: AGPL-3.0-only
// Session and wire handling follow Nota's AsioSession.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};
use std::{slice, thread};

use crate::asio_format::{SampleFormat, clear};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub driver_name: String,
    pub sample_rate: u32,
    pub rate_refused: bool,
    pub buffer_frames: u32,
    pub input_latency: u32,
    pub output_latency: u32,
    pub input_channels: Vec<String>,
    pub output_channels: Vec<String>,
    pub supported_inputs: Vec<bool>,
    /// The driver may restrict buffered input channels to the requested pair.
    pub active_inputs: Vec<bool>,
    pub supported_outputs: Vec<bool>,
}

pub(super) type Render = Box<dyn FnMut(Option<i64>, &[f32], &mut [f32]) + Send>;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub(super) input: i32,
    pub(super) channel: i32,
    pub(super) halves: [*mut u8; 2],
}

const OPEN: u8 = 1;
const BUSY: u8 = 2;
const DISABLED: u8 = 4;
const MESSAGES_OFF: usize = 1usize << (usize::BITS - 1);
const MAX_CHANNELS: i32 = 1_024;
const MAX_INTERLEAVED_SAMPLES: usize = 16 * 1_024 * 1_024;
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) const RESET: u32 = 1;
pub(super) const LATENCIES: u32 = 4;
pub(super) const RATE: u32 = 8;
#[cfg(all(windows, target_pointer_width = "64"))]
pub(super) const PANEL_FAILED: u32 = 16;
pub(super) const FAILED: u32 = 32;
const RESET_PENDING: u32 = 64;

struct Watchdog {
    ticks: u64,
    last_tick: Instant,
}

pub(super) struct Route {
    gate: AtomicU8,
    playback: AtomicPtr<Playback>,
    configured_rate: AtomicU32,
    faults: AtomicU32,
    watchdog: Mutex<Option<Watchdog>>,
    messages: AtomicUsize,
    ticks: AtomicU64,
    xruns: AtomicU64,
}

impl Route {
    pub(super) const fn new() -> Self {
        Self {
            gate: AtomicU8::new(0),
            playback: AtomicPtr::new(null_mut()),
            configured_rate: AtomicU32::new(0),
            faults: AtomicU32::new(0),
            watchdog: Mutex::new(None),
            messages: AtomicUsize::new(MESSAGES_OFF),
            ticks: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
        }
    }

    pub(super) fn allow_messages(&self, enabled: bool) {
        if enabled {
            self.messages.fetch_and(!MESSAGES_OFF, AcqRel);
        } else {
            self.messages.fetch_or(MESSAGES_OFF, AcqRel);
        }
    }

    fn message_guard(&self) -> Option<MessageGuard<'_>> {
        let prior = self.messages.fetch_add(1, Acquire);
        let guard = MessageGuard(&self.messages);
        if prior & MESSAGES_OFF != 0 || self.gate.load(Acquire) & DISABLED != 0 {
            return None;
        }
        Some(guard)
    }

    pub(super) fn reset(&self) {
        self.configured_rate.store(0, Relaxed);
        self.faults.store(0, Relaxed);
        self.xruns.store(0, Relaxed);
        self.disarm_watchdog();
        self.gate.store(0, Release);
    }

    pub(super) fn disable(&self) {
        self.gate.fetch_or(DISABLED, AcqRel);
        self.close();
        self.allow_messages(false);
    }

    pub(super) fn close(&self) {
        self.gate.fetch_and(!OPEN, AcqRel);
    }

    pub(super) fn arm_watchdog(&self, now: Instant) {
        *self.watchdog.lock().unwrap() = Some(Watchdog {
            ticks: self.ticks.load(Relaxed),
            last_tick: now,
        });
    }

    pub(super) fn disarm_watchdog(&self) {
        *self.watchdog.lock().unwrap() = None;
    }

    pub(super) fn check_watchdog(&self, now: Instant, panel_open: bool) {
        let mut watchdog = self.watchdog.lock().unwrap();
        let Some(clock) = watchdog.as_mut() else {
            return;
        };
        let ticks = self.ticks.load(Relaxed);
        if ticks != clock.ticks || panel_open {
            clock.ticks = ticks;
            clock.last_tick = now;
        } else if now.saturating_duration_since(clock.last_tick) >= CALL_TIMEOUT {
            self.notify(FAILED);
            self.close();
            *watchdog = None;
        }
    }

    pub(super) fn notify(&self, event: u32) {
        let flags = if event == RESET {
            RESET | RESET_PENDING
        } else {
            event
        };
        self.faults.fetch_or(flags, Release);
    }

    pub(super) fn faults(&self) -> u32 {
        self.faults.load(Acquire) & !RESET_PENDING
    }

    pub(super) fn xrun_count(&self) -> u64 {
        self.xruns.load(Relaxed)
    }

    pub(super) fn take_reset(&self) -> bool {
        self.faults.fetch_and(!RESET_PENDING, AcqRel) & RESET_PENDING != 0
    }

    pub(super) fn rate_changed(&self, rate: f64) {
        let Some(_guard) = self.message_guard() else {
            return;
        };
        let configured = self.configured_rate.load(Acquire);
        let rate = valid_rate(rate).unwrap_or(0);
        if configured != 0 && rate != configured {
            self.notify(RATE);
        }
    }

    pub(super) fn message(&self, selector: i32, value: i32) -> i32 {
        let Some(_guard) = self.message_guard() else {
            return 0;
        };
        match selector {
            1 => i32::from(matches!(value, 2..=7 | 15)),
            2 => 2,
            3 | 4 => {
                self.notify(RESET);
                1
            }
            5 | 15 => {
                if self.gate.load(Acquire) & OPEN != 0 {
                    let _ = self
                        .xruns
                        .fetch_update(Relaxed, Relaxed, |n| n.checked_add(1));
                }
                1
            }
            6 => {
                self.notify(LATENCIES);
                1
            }
            7 => 1,
            _ => 0,
        }
    }

    pub(super) fn switch(&self, half: i32, position: impl FnOnce() -> Option<i64>) {
        if !matches!(half, 0 | 1)
            || self
                .gate
                .compare_exchange(OPEN, OPEN | BUSY, Acquire, Relaxed)
                .is_err()
        {
            return;
        }
        let _guard = SwitchGuard(&self.gate);
        self.ticks.fetch_add(1, Relaxed);
        // The control thread publishes a stable pointer before OPEN, then
        // closes admission and waits for BUSY to clear before touching it.
        let playback = unsafe { &mut *self.playback.load(Relaxed) };
        playback.process(self, half as usize, position());
    }

    fn drain(&self) -> Result<(), String> {
        self.close();
        let deadline = Instant::now() + CALL_TIMEOUT;
        while self.gate.load(Acquire) & BUSY != 0 || self.messages.load(Acquire) > MESSAGES_OFF {
            if Instant::now() >= deadline {
                return Err("ASIO callback did not finish".into());
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.playback.store(null_mut(), Relaxed);
        Ok(())
    }
}

struct SwitchGuard<'a>(&'a AtomicU8);

impl Drop for SwitchGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!BUSY, Release);
    }
}

struct MessageGuard<'a>(&'a AtomicUsize);

impl Drop for MessageGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Release);
    }
}

pub(super) struct Channel {
    pub(super) name: String,
    pub(super) format: i32,
}

// The owning device stays alive until the callback route has drained.
#[derive(Clone, Copy)]
pub(super) struct OutputReady {
    pub(super) device: *mut c_void,
    pub(super) call: unsafe fn(*mut c_void),
}

pub(super) trait Device {
    fn name(&self) -> String;
    fn channels(&self) -> Result<(i32, i32), String>;
    fn rate(&self) -> Option<f64>;
    fn set_rate(&self, rate: f64) -> bool;
    fn buffer_size(&self) -> Result<(i32, i32, i32), String>;
    fn channel(&self, input: bool, index: i32) -> Result<Channel, String>;
    fn create_buffers(&self, buffers: &mut [Buffer], frames: i32) -> Result<(), String>;
    fn latencies(&self) -> (u32, u32);
    fn output_ready(&self) -> Option<OutputReady>;
    fn start(&self) -> Result<(), String>;
    fn stop(&self) -> Result<(), String>;
    fn dispose_buffers(&self) -> Result<(), String>;
    #[cfg(all(windows, target_pointer_width = "64"))]
    fn control_panel(&self) -> Result<(), String>;
}

pub(super) struct Session<'a, D> {
    route: &'a Route,
    pub(super) device: D,
    wire: Vec<Buffer>,
    playback: Option<NonNull<Playback>>,
    buffered: bool,
    started: bool,
}

impl<'a, D: Device> Session<'a, D> {
    pub(super) fn new(device: D, route: &'a Route) -> Self {
        Self {
            route,
            device,
            wire: Vec::new(),
            playback: None,
            buffered: false,
            started: false,
        }
    }

    pub(super) fn prepare(
        &mut self,
        preferred_rate: Option<u32>,
        input_pair: u16,
        output_pair: u16,
    ) -> Result<DriverConfig, String> {
        let (ins, outs) = self.device.channels()?;
        if !(0..=MAX_CHANNELS).contains(&ins) || !(1..=MAX_CHANNELS).contains(&outs) {
            return Err(format!(
                "ASIO invalid channel counts: {ins} inputs, {outs} outputs"
            ));
        }
        let current = self.device.rate();
        let mut actual = current.and_then(valid_rate);
        let mut rate_refused = false;
        if let Some(requested) = preferred_rate.filter(|rate| *rate > 0)
            && current != Some(f64::from(requested))
        {
            if self.device.set_rate(f64::from(requested)) {
                actual = self.device.rate().and_then(valid_rate);
            }
            rate_refused = actual != Some(requested);
        }
        let sample_rate = actual.ok_or("ASIO driver has no valid sample clock")?;
        self.route.configured_rate.store(sample_rate, Release);

        let (min, max, preferred) = self.device.buffer_size()?;
        let frames = if preferred > 0 { preferred } else { min };
        if frames <= 0
            || frames < min
            || frames > max
            || frames as usize * (ins + outs) as usize > MAX_INTERLEAVED_SAMPLES
        {
            return Err(format!("ASIO invalid buffer size: {frames} frames"));
        }
        let inputs = self.read_channels(true, ins)?;
        let outputs = self.read_channels(false, outs)?;
        let selected_out = clamp_pair(output_pair, outs);
        for channel in outputs.iter().skip(selected_out).take(2) {
            if SampleFormat::from_code(channel.format).is_none() {
                return Err(format!(
                    "ASIO unsupported output format {} on {}",
                    channel.format, channel.name
                ));
            }
        }

        let mut lanes = build_lanes(&outputs, &inputs, None);
        let mut wire: Vec<_> = lanes.iter().map(|lane| lane.buffer).collect();
        let mut created = self.device.create_buffers(&mut wire, frames);
        if created.is_err() && ins > 2 {
            let restricted = build_lanes(&outputs, &inputs, Some(clamp_pair(input_pair, ins)));
            if restricted.len() < lanes.len() {
                lanes = restricted;
                wire = lanes.iter().map(|lane| lane.buffer).collect();
                created = self.device.create_buffers(&mut wire, frames);
            }
        }
        created?;
        self.buffered = true;
        self.wire = wire;
        for (lane, info) in lanes.iter_mut().zip(&self.wire) {
            if info.halves.iter().any(|half| half.is_null()) {
                return Err("ASIO driver returned a null buffer".into());
            }
            lane.buffer.halves = info.halves;
        }

        let mut active_inputs = vec![false; inputs.len()];
        for lane in &lanes {
            if lane.buffer.input != 0 && lane.format.is_some() {
                active_inputs[lane.buffer.channel as usize] = true;
            }
        }

        let mut playback = Box::new(Playback {
            frames: frames as usize,
            inputs: ins as usize,
            outputs: outs as usize,
            input: vec![0.0; frames as usize * ins as usize],
            output: vec![0.0; frames as usize * outs as usize],
            lanes,
            render: None,
            output_ready: None,
            last_position: None,
        });
        playback.silence(0);
        playback.silence(1);
        let (input_latency, output_latency) = self.device.latencies();
        playback.output_ready = self.device.output_ready();
        self.playback = NonNull::new(Box::into_raw(playback));

        let supported_inputs = inputs
            .iter()
            .map(|channel| SampleFormat::from_code(channel.format).is_some())
            .collect();
        let supported_outputs = outputs
            .iter()
            .map(|channel| SampleFormat::from_code(channel.format).is_some())
            .collect();
        Ok(DriverConfig {
            driver_name: self.device.name(),
            sample_rate,
            rate_refused,
            buffer_frames: frames as u32,
            input_latency,
            output_latency,
            input_channels: inputs.into_iter().map(|channel| channel.name).collect(),
            output_channels: outputs.into_iter().map(|channel| channel.name).collect(),
            supported_inputs,
            active_inputs,
            supported_outputs,
        })
    }

    fn read_channels(&self, input: bool, count: i32) -> Result<Vec<Channel>, String> {
        (0..count)
            .map(|index| {
                let mut channel = self.device.channel(input, index)?;
                if channel.name.is_empty() {
                    let direction = if input { "In" } else { "Out" };
                    channel.name = format!("{direction} {}", index + 1);
                }
                Ok(channel)
            })
            .collect()
    }

    pub(super) fn start(&mut self, render: Render) -> Result<(), String> {
        if self.started {
            return Err("ASIO driver is already running".into());
        }
        let mut pointer = self.playback.ok_or("ASIO buffers are unavailable")?;
        // A prepared session has no admitted callback. The boxed storage stays
        // at a fixed address until shutdown successfully drains the route.
        let playback = unsafe { pointer.as_mut() };
        playback.silence(0);
        playback.silence(1);
        playback.last_position = None;
        playback.render = Some(render);
        self.route.playback.store(pointer.as_ptr(), Relaxed);
        self.route
            .gate
            .compare_exchange(0, OPEN, Release, Relaxed)
            .map_err(|_| "ASIO callback route is closed")?;

        // A failed start can have delivered callbacks before reporting failure.
        self.started = true;
        if let Err(error) = self.device.start() {
            self.route.close();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn stop(&mut self) -> Result<(), String> {
        self.route.drain()?;
        if self.started {
            self.device.stop()?;
            self.started = false;
        }
        if let Some(mut playback) = self.playback {
            unsafe { playback.as_mut() }.render = None;
        }
        Ok(())
    }

    pub(super) fn shutdown(&mut self) -> Result<(), String> {
        self.route.allow_messages(false);
        self.stop()?;
        if self.buffered {
            self.device.dispose_buffers()?;
            self.buffered = false;
        }
        if let Some(playback) = self.playback.take() {
            drop(unsafe { Box::from_raw(playback.as_ptr()) });
        }
        Ok(())
    }
}

fn clamp_pair(pair: u16, channels: i32) -> usize {
    if i32::from(pair) < channels {
        usize::from(pair)
    } else {
        0
    }
}

pub(super) fn valid_rate(value: f64) -> Option<u32> {
    let rounded = value.round();
    (rounded >= 1.0 && rounded <= f64::from(u32::MAX)).then_some(rounded as u32)
}

struct Lane {
    buffer: Buffer,
    width: usize,
    code: i32,
    format: Option<SampleFormat>,
}

fn build_lanes(outputs: &[Channel], inputs: &[Channel], input_pair: Option<usize>) -> Vec<Lane> {
    let mut lanes = Vec::new();
    for (input, channels) in [(false, outputs), (true, inputs)] {
        for (index, channel) in channels.iter().enumerate() {
            let format = SampleFormat::from_code(channel.format);
            let width = format
                .map(SampleFormat::bytes_per_sample)
                .or(match channel.format {
                    0 => Some(2),
                    1 => Some(3),
                    2 | 3 | 8..=11 => Some(4),
                    4 => Some(8),
                    _ => None,
                });
            if input
                && (format.is_none()
                    || input_pair.is_some_and(|first| index < first || index > first + 1))
            {
                continue;
            }
            // Unknown output formats have no trustworthy buffer width.
            let Some(width) = width else { continue };
            lanes.push(Lane {
                buffer: Buffer {
                    input: i32::from(input),
                    channel: index as i32,
                    halves: [null_mut(); 2],
                },
                width,
                code: channel.format,
                format,
            });
        }
    }
    lanes
}

struct Playback {
    frames: usize,
    inputs: usize,
    outputs: usize,
    input: Vec<f32>,
    output: Vec<f32>,
    lanes: Vec<Lane>,
    render: Option<Render>,
    output_ready: Option<OutputReady>,
    last_position: Option<i64>,
}

impl Playback {
    fn silence(&self, half: usize) {
        for lane in self.lanes.iter().filter(|lane| lane.buffer.input == 0) {
            // ASIO supplies one writable planar buffer of frames * width per half.
            let wire = unsafe {
                slice::from_raw_parts_mut(lane.buffer.halves[half], self.frames * lane.width)
            };
            let _ = clear(lane.code, wire, self.frames);
        }
    }

    fn process(&mut self, route: &Route, half: usize, position: Option<i64>) {
        if let Some(position) = position {
            if let Some(delta) = self
                .last_position
                .and_then(|last| position.checked_sub(last))
                && delta > 0
                && delta % self.frames as i64 != 0
            {
                route.notify(RESET);
            }
            self.last_position = Some(position);
        }
        if route.faults() != 0 {
            self.silence(half);
            if let Some(ready) = self.output_ready {
                unsafe { (ready.call)(ready.device) };
            }
            return;
        }
        self.input.fill(0.0);
        self.output.fill(0.0);
        for lane in self.lanes.iter().filter(|lane| lane.buffer.input != 0) {
            // The driver owns these buffers. Callback admission serializes access.
            let wire = unsafe {
                slice::from_raw_parts(lane.buffer.halves[half], self.frames * lane.width)
            };
            if let Some(format) = lane.format {
                let _ = format.decode(
                    wire,
                    &mut self.input[lane.buffer.channel as usize..],
                    self.inputs,
                    self.frames,
                );
            }
        }
        if let Some(render) = self.render.as_mut()
            && let Err(panic) = catch_unwind(AssertUnwindSafe(|| {
                render(position, &self.input, &mut self.output)
            }))
        {
            self.output.fill(0.0);
            route.close();
            route.notify(FAILED);
            // A user-defined panic payload may itself unwind on drop.
            std::mem::forget(panic);
        }
        for lane in self.lanes.iter().filter(|lane| lane.buffer.input == 0) {
            let wire = unsafe {
                slice::from_raw_parts_mut(lane.buffer.halves[half], self.frames * lane.width)
            };
            if let Some(format) = lane.format {
                let _ = format.encode(
                    &self.output[lane.buffer.channel as usize..],
                    self.outputs,
                    wire,
                    self.frames,
                );
            } else {
                let _ = clear(lane.code, wire, self.frames);
            }
        }
        if let Some(ready) = self.output_ready {
            unsafe { (ready.call)(ready.device) };
        }
    }
}

#[cfg(test)]
#[test]
fn asio_dropout_count_saturates_instead_of_wrapping() {
    let route = Route::new();
    route.allow_messages(true);
    route.gate.store(OPEN, Relaxed);
    route.xruns.store(u64::MAX - 1, Relaxed);

    assert_eq!(route.message(15, 0), 1);
    assert_eq!(route.message(5, 0), 1);
    assert_eq!(route.xrun_count(), u64::MAX);
}
