// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Device, InputConfig, InputDevice, InputProblem, InputStatus,
    capture::{Capture, State},
};
use crate::IoError;
use std::{
    cell::UnsafeCell,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{
            AtomicU8,
            Ordering::{AcqRel, Acquire, Relaxed, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};

const MAX_CAPTURES: usize = 16;
const OPEN: u8 = 1;
const IN_CALLBACK: u8 = 2;

type CheckProblem = Box<dyn Fn() -> Option<InputProblem> + Send + Sync>;

pub(super) struct Active {
    pub(super) config: InputConfig,
    channels: Vec<bool>,
    check_problem: Mutex<Option<CheckProblem>>,
    pub(super) session: Mutex<Session>,
    captures: [CaptureSlot; MAX_CAPTURES + 1],
}

pub(super) struct Session {
    alive: bool,
    shared: bool,
}

#[derive(Default)]
struct CaptureSlot {
    gate: AtomicU8,
    capture: UnsafeCell<Option<Capture>>,
}

// SAFETY: session control serializes publication and reclamation with its mutex.
// The callback has exclusive access between setting and clearing IN_CALLBACK.
// Control publishes before opening admission and waits for that callback to
// finish after closing admission before reclaiming.
unsafe impl Sync for CaptureSlot {}

impl CaptureSlot {
    fn is_open(&self) -> bool {
        self.gate.load(Relaxed) & OPEN != 0
    }

    // SAFETY: the caller holds the session guard and the slot is closed and empty.
    unsafe fn publish(&self, capture: Capture) {
        unsafe { *self.capture.get() = Some(capture) };
        self.gate.store(OPEN, Release);
    }

    fn process(&self, process: impl FnOnce(&mut Capture)) {
        if !self.is_open()
            || self
                .gate
                .compare_exchange(OPEN, OPEN | IN_CALLBACK, Acquire, Relaxed)
                .is_err()
        {
            return;
        }
        let _admission = CallbackAdmission(&self.gate);
        // SAFETY: IN_CALLBACK keeps the capture alive and exclusively accessible.
        if let Some(capture) = unsafe { &mut *self.capture.get() } {
            process(capture);
        }
    }

    fn close(&self) -> bool {
        self.gate.fetch_and(!OPEN, AcqRel) & OPEN != 0
    }

    // SAFETY: the caller holds the session guard and has closed this slot.
    unsafe fn reclaim(&self) -> Option<Capture> {
        while self.gate.load(Acquire) & IN_CALLBACK != 0 {
            thread::sleep(Duration::from_millis(1));
        }
        unsafe { (*self.capture.get()).take() }
    }
}

struct CallbackAdmission<'a>(&'a AtomicU8);

impl Drop for CallbackAdmission<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!IN_CALLBACK, Release);
    }
}

impl Active {
    pub(super) fn new(
        config: InputConfig,
        channels: &[bool],
        problem: impl Fn() -> Option<InputProblem> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Active {
            config,
            channels: channels.to_owned(),
            check_problem: Mutex::new(Some(Box::new(problem))),
            session: Mutex::new(Session {
                alive: true,
                shared: false,
            }),
            captures: std::array::from_fn(|_| CaptureSlot::default()),
        })
    }

    pub(super) fn close(&self) {
        let mut session = lock(&self.session);
        session.alive = false;
        let closing = self.captures.each_ref().map(CaptureSlot::close);
        let mut check_problem = lock(&self.check_problem);
        if closing.contains(&true) {
            let problem = check_problem
                .as_ref()
                .and_then(|check| check())
                .unwrap_or(InputProblem::DeviceUnavailable);
            for (slot, was_open) in self.captures.iter().zip(closing) {
                // SAFETY: we hold the session guard and have closed all slots.
                if was_open && let Some(capture) = unsafe { slot.reclaim() } {
                    capture.state.fail(problem);
                }
            }
        }
        *check_problem = None;
    }

    pub(super) fn process<T: Copy>(
        &self,
        position: Option<i64>,
        host_time: Option<u64>,
        samples: &[T],
        convert: impl Fn(T) -> f32 + Copy,
    ) {
        if !self.captures.iter().any(CaptureSlot::is_open) {
            return;
        }
        let channels = usize::from(self.config.channels);
        if !samples.len().is_multiple_of(channels) {
            for slot in &self.captures {
                slot.process(|capture| capture.state.fail(InputProblem::StreamInvalidated));
            }
            return;
        }
        for slot in &self.captures {
            slot.process(|capture| {
                capture.process_samples(
                    position,
                    host_time,
                    samples.len() / channels,
                    Ok(samples),
                    convert,
                );
            });
        }
    }

    fn problem(&self) -> Option<InputProblem> {
        lock(&self.check_problem)
            .as_ref()
            .map_or(Some(InputProblem::DeviceUnavailable), |check| check())
    }

    pub(super) fn accepts(&self, route: super::InputChannels) -> bool {
        let available = |index: u16| {
            self.channels
                .get(usize::from(index))
                .copied()
                .unwrap_or(false)
        };
        match route {
            super::InputChannels::Mono(channel) => available(channel),
            super::InputChannels::Stereo(pair) => available(pair.left) && available(pair.right),
        }
    }

    pub(super) fn start(
        self: Arc<Self>,
        capture: Capture,
        share_session: bool,
    ) -> Result<Stream, IoError> {
        let state = Arc::clone(&capture.state);
        if let Some(latency) = self.config.latency_frames {
            state.latency_frames.store(latency, Relaxed);
        }
        let mut session = lock(&self.session);
        let unavailable = || IoError::AudioDeviceUnavailable(self.config.device_id.clone());
        if !session.alive || self.problem().is_some() {
            return Err(unavailable());
        }
        // Reserve one tap for monitoring. It never consumes a Session lane or a take clock.
        let slot = if capture.monitor_only() {
            if self.captures[MAX_CAPTURES].is_open() {
                return Err(unavailable());
            }
            MAX_CAPTURES
        } else {
            let lanes = &self.captures[..MAX_CAPTURES];
            if !(session.shared && share_session) && lanes.iter().any(CaptureSlot::is_open) {
                return Err(unavailable());
            }
            session.shared = share_session;
            lanes
                .iter()
                .position(|slot| !slot.is_open())
                .ok_or_else(unavailable)?
        };
        // SAFETY: the session guard protects the empty, closed slot.
        unsafe { self.captures[slot].publish(capture) };
        drop(session);
        Ok(Stream {
            active: self,
            state,
            slot,
            started: Instant::now(),
        })
    }
}

pub(super) struct Stream {
    active: Arc<Active>,
    state: Arc<State>,
    slot: usize,
    started: Instant,
}

impl Stream {
    pub(super) fn status(&self) -> InputStatus {
        if let Some(problem) = self.active.problem() {
            self.state.fail(problem);
        } else if self.started.elapsed() >= Duration::from_secs(3)
            && self.state.status().callbacks == 0
        {
            self.state.fail(InputProblem::StartupTimeout);
        }
        self.state.status()
    }

    pub(super) fn stop(self) -> InputStatus {
        self.status();
        let state = Arc::clone(&self.state);
        drop(self);
        state.status()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let session = lock(&self.active.session);
        let slot = &self.active.captures[self.slot];
        slot.close();
        // SAFETY: the session guard keeps the slot closed until it is reclaimed.
        let capture = unsafe { slot.reclaim() };
        drop(session);
        drop(capture);
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A handle to the currently open input. Clones cannot reopen the device.
#[derive(Clone)]
pub struct InputPort(Arc<Active>);

impl PartialEq for InputPort {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl InputPort {
    /// A monitor can be revoked without interrupting an independently authorized take.
    pub fn recording(&self) -> bool {
        self.0.captures[..MAX_CAPTURES]
            .iter()
            .any(CaptureSlot::is_open)
    }

    pub fn device(&self) -> InputDevice {
        InputDevice {
            config: self.0.config.clone(),
            device: Device::Shared(self.0.clone()),
        }
    }
}

/// Serial input callback for an embedded host. Dropping it revokes every tap.
pub struct InputWriter(pub(super) Arc<Active>);

impl InputWriter {
    pub fn push(&mut self, position: i64, host_time: u64, samples: &[f32]) {
        self.0
            .process(Some(position), Some(host_time), samples, |s| s);
    }
}

impl Drop for InputWriter {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Connect an interleaved input callback to recording and monitoring without opening hardware.
pub fn input_port(
    config: InputConfig,
    channels: &[bool],
) -> Result<(InputWriter, InputPort), IoError> {
    if config.channels == 0
        || config.sample_rate == 0
        || channels.len() != usize::from(config.channels)
    {
        return Err(IoError::InvalidInputRoutes);
    }
    let active = Active::new(config, channels, || None);
    Ok((InputWriter(active.clone()), InputPort(active)))
}

impl InputDevice {
    /// Keep the authorized device open while monitor and take subscriptions change.
    pub fn start_shared(self) -> Result<(super::Input, InputPort), IoError> {
        let channels: Vec<_> = (0..self.config.channels)
            .map(|c| self.accepts(super::InputChannels::Mono(c)))
            .collect();
        let (writer, port) = input_port(self.config.clone(), &channels)?;
        let capture = Capture::with_writer(self.config.channels, writer);
        self.start_capture(capture, false)
            .map(|stream| (stream, port))
    }

    pub fn accepts(&self, channels: super::InputChannels) -> bool {
        match &self.device {
            Device::Shared(active) => active.accepts(channels),
            _ => channels.validate(self.config.channels).is_ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputChannels, InputMonitor, input::capture::heap_ops_during};

    #[test]
    fn f0859_shared_input_survives_two_takes_and_revokes_its_taps_on_close() {
        let (mut writer, source) = input_port(
            InputConfig {
                device_id: "fixture".into(),
                device_name: "Synthetic".into(),
                sample_rate: 48_000,
                channels: 3,
                buffer_frames: None,
                latency_frames: None,
            },
            &[true, false, true],
        )
        .unwrap();
        let (owner, port) = source.device().start_shared().unwrap();
        assert!(!port.device().accepts(InputChannels::Mono(1)));
        let (sink, mut monitor) = ndms_recording::monitor_pair(8).unwrap();
        let listen = port
            .device()
            .start(
                7,
                0,
                vec![],
                Some(InputMonitor {
                    channels: InputChannels::Mono(2),
                    sink,
                }),
            )
            .unwrap();
        assert!(!port.recording());
        writer.push(101, 1, &[0.0, 0.0, 0.125]);
        for i in 0..2 {
            let (record, mut data) = port.device().start_blocks(8).unwrap();
            assert!(port.recording());
            assert_eq!(
                heap_ops_during(|| writer.push(102 + i, 2, &[0.25, 0.0, 0.5])),
                0
            );
            assert_eq!(record.stop().unwrap().next_frame, 1);
            assert!(!port.recording());
            let mut frame = [0.0; 3];
            assert_eq!(data.read(&mut frame), 1);
            assert_eq!(frame, [0.25, 0.0, 0.5]);
        }
        writer.push(104, 3, &[0.0, 0.0, -0.125]);
        let mut frames = [[0.0; 2]; 4];
        assert!(monitor.mix_live(7, &mut frames, 1.0));
        assert_eq!(frames, [[0.125; 2], [0.5; 2], [0.5; 2], [-0.125; 2]]);
        assert_eq!(owner.stop().unwrap().next_frame, 4);
        assert!(!monitor.mix_live(7, &mut frames, 1.0));
        assert_eq!(
            listen.status().problem,
            Some(InputProblem::DeviceUnavailable)
        );
        assert!(port.device().start_blocks(8).is_err());
    }
}
