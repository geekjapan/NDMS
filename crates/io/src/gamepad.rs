// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
use std::{
    sync::mpsc::{Receiver, Sender},
    thread::JoinHandle,
};

#[cfg(target_os = "macos")]
mod macos;

pub const AXES: usize = 6;
pub const STICK_AXES: usize = 4;
pub const DPAD_UP: i32 = -1000;
pub const DPAD_DOWN: i32 = -1001;
pub const DPAD_LEFT: i32 = -1002;
pub const DPAD_RIGHT: i32 = -1003;

pub const BUTTON_IDS: [i32; 12] = [
    1, 2, 3, 4, 5, 6, 7, 8, DPAD_UP, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT,
];
const MAX_PADS: usize = 8;
const EDGE_CAPACITY: usize = 256;

/// Identifies a connection independently of its current slot in the device list.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PadId(u64);

impl std::fmt::Display for PadId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "gc-{}", self.0)
    }
}

/// One controller's raw state. The backend token identifies the attachment across samples.
pub struct Sample<'a> {
    pub token: usize,
    pub name: &'a CStr,
    pub buttons: [bool; BUTTON_IDS.len()],
    pub axes: [f32; AXES],
}

#[derive(Clone)]
pub struct Device {
    pub id: PadId,
    pub name: CString,
    pub connected_at: u64,
    /// Left and right stick x/y (centred at 64), then left and right triggers (resting at 0).
    pub axes: [i32; AXES],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ButtonEdge {
    pub pad: PadId,
    pub button: i32,
    pub pressed: bool,
    pub host_time: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Button(ButtonEdge),
    Disconnected { pad: PadId, host_time: u64 },
}

#[derive(Default)]
pub struct Poll {
    pub devices: Vec<Device>,
    pub events: VecDeque<Event>,
    /// Host time through which this poll has consumed controller samples.
    pub sampled_at: Option<u64>,
    /// A lost release is possible. Consumers should release held notes and discard this batch.
    pub overrun: bool,
}

struct Attached {
    device: Device,
    token: usize,
    buttons: [bool; BUTTON_IDS.len()],
}

#[derive(Default)]
struct Input {
    devices: Vec<Attached>,
    events: VecDeque<Event>,
    overrun: bool,
    sampled_at: Option<u64>,
    next_uid: u64,
    slot_events: bool,
}

impl Input {
    fn update(&mut self, frames: &[Sample<'_>], host_time: u64) {
        self.sampled_at = Some(host_time);
        let frames = &frames[..frames.len().min(MAX_PADS)];
        let attached = |token| frames.iter().any(|frame| frame.token == token);
        if self.slot_events {
            self.events.retain(|event| {
                matches!(event, Event::Button(edge) if self.devices.iter().any(|pad| {
                    pad.device.id == edge.pad && attached(pad.token)
                }))
            });
        }
        let slot_events = self.slot_events;
        let mut enqueue = |event| {
            if self.events.len() < EDGE_CAPACITY {
                self.events.push_back(event);
            } else {
                self.overrun = true;
            }
        };
        self.devices.retain(|pad| {
            let attached = attached(pad.token);
            if !attached && !slot_events {
                enqueue(Event::Disconnected {
                    pad: pad.device.id,
                    host_time,
                });
            }
            attached
        });

        for frame in frames {
            let index = self.devices.iter().position(|pad| pad.token == frame.token);
            let index = index.unwrap_or_else(|| {
                self.next_uid += 1;
                self.devices.push(Attached {
                    device: Device {
                        id: PadId(self.next_uid),
                        name: frame.name.to_owned(),
                        connected_at: host_time,
                        axes: [0; AXES],
                    },
                    token: frame.token,
                    buttons: [false; BUTTON_IDS.len()],
                });
                self.devices.len() - 1
            });
            let pad = &mut self.devices[index];
            pad.device.axes = std::array::from_fn(|axis| axis_value(axis, frame.axes[axis]));
            for ((button, &before), &pressed) in
                BUTTON_IDS.into_iter().zip(&pad.buttons).zip(&frame.buttons)
            {
                if before != pressed {
                    enqueue(Event::Button(ButtonEdge {
                        pad: pad.device.id,
                        button,
                        pressed,
                        host_time,
                    }));
                }
            }
            pad.buttons = frame.buttons;
        }
    }

    fn clear(&mut self) {
        self.devices.clear();
        self.events.clear();
        self.overrun = false;
        self.sampled_at = None;
    }
}

fn axis_value(axis: usize, value: f32) -> i32 {
    let value = if value.is_finite() { value } else { 0.0 };
    if axis >= STICK_AXES {
        return (value.clamp(0.0, 1.0) * 127.0).round() as i32;
    }
    let deadzone = 0.10;
    let value = value.clamp(-1.0, 1.0);
    let distance = ((value.abs() - deadzone) / (1.0 - deadzone)).max(0.0);
    (distance.copysign(value) * 63.5 + 63.5).round() as i32
}

#[cfg(target_os = "macos")]
struct Worker {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
pub struct Gamepad {
    inputs: Arc<Mutex<Input>>,
    #[cfg(target_os = "macos")]
    worker: Option<Worker>,
}

impl Gamepad {
    /// Keep only events addressable by a current device slot for the legacy ABI.
    pub fn for_slots() -> Self {
        Self {
            inputs: Arc::new(Mutex::new(Input {
                slot_events: true,
                ..Input::default()
            })),
            #[cfg(target_os = "macos")]
            worker: None,
        }
    }

    /// Start sampling macOS controllers. Other platforms have no native source.
    pub fn start(&mut self) {
        #[cfg(target_os = "macos")]
        self.start_worker(macos::run);
    }

    #[cfg(target_os = "macos")]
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

    pub fn stop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop.send(());
            let _ = worker.thread.join();
        }
        if let Ok(mut input) = self.inputs.lock() {
            input.clear();
        }
    }

    /// Supply an inventory snapshot from a software source, without starting the native worker.
    pub fn sample(&mut self, frames: &[Sample<'_>], host_time: u64) {
        if let Ok(mut input) = self.inputs.lock() {
            input.update(frames, host_time);
        }
    }

    pub fn poll(&self) -> Poll {
        let Ok(mut input) = self.inputs.lock() else {
            return Poll::default();
        };
        #[cfg(target_os = "macos")]
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            input.clear();
        }
        Poll {
            devices: input.devices.iter().map(|pad| pad.device.clone()).collect(),
            events: std::mem::take(&mut input.events),
            sampled_at: input.sampled_at,
            overrun: std::mem::take(&mut input.overrun),
        }
    }

    pub fn count(&self) -> usize {
        self.inputs.lock().map_or(0, |input| input.devices.len())
    }

    pub fn device(&self, index: usize) -> Option<Device> {
        Some(self.inputs.lock().ok()?.devices.get(index)?.device.clone())
    }

    /// Translate stable IDs to current slots while draining for the legacy C ABI.
    pub fn drain_slots(&self, max: usize, mut visit: impl FnMut(usize, ButtonEdge)) -> usize {
        let Ok(mut input) = self.inputs.lock() else {
            return 0;
        };
        let mut count = 0;
        while count < max {
            let Some(event) = input.events.pop_front() else {
                break;
            };
            let Event::Button(edge) = event else {
                continue;
            };
            if let Some(slot) = input
                .devices
                .iter()
                .position(|pad| pad.device.id == edge.pad)
            {
                visit(slot, edge);
                count += 1;
            }
        }
        count
    }
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests;
