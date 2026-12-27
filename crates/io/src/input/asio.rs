// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Device, InputConfig, InputDevice, InputProblem, InputStatus,
    capture::{Capture, State},
};
use crate::IoError;
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    serial: 0,
    active: None,
});

struct Registry {
    serial: u64,
    active: Option<Arc<Active>>,
}

pub(crate) struct Lease(Arc<Active>);

impl Lease {
    pub(crate) fn config(&self) -> &InputConfig {
        &self.0.config
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut registry = lock(&REGISTRY);
        let mut session = lock(&self.0.session);
        let mut check_problem = lock(&self.0.check_problem);
        session.alive = false;
        if let Some(capture) = session.capture.take() {
            let problem = check_problem
                .as_ref()
                .and_then(|check| check())
                .unwrap_or(InputProblem::DeviceUnavailable);
            capture.state.fail(problem);
        }
        *check_problem = None;
        registry.active = None;
    }
}

pub(crate) struct Writer(Arc<Active>);

impl Writer {
    /// Publish the next buffer from the serial ASIO audio callback.
    pub(crate) fn process(&mut self, position: Option<i64>, samples: &[f32]) {
        // The control thread owns every attach/detach and the associated destruction.
        if let Ok(mut session) = self.0.session.try_lock()
            && let Some(capture) = &mut session.capture
        {
            let channels = usize::from(self.0.config.channels);
            if !samples.len().is_multiple_of(channels) {
                capture.state.fail(InputProblem::StreamInvalidated);
                return;
            }
            #[cfg(target_os = "windows")]
            let host_time = {
                let config = &self.0.config;
                let latency_ns = u64::from(config.latency_frames.unwrap_or(0)) * 1_000_000_000
                    / u64::from(config.sample_rate);
                Some(crate::midi_host_time().saturating_sub(latency_ns))
            };
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let host_time = Some(crate::midi_host_time());
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            let host_time = None;
            capture.process(position, host_time, samples.len() / channels, Ok(samples));
        }
    }
}

pub(crate) fn register(
    mut config: InputConfig,
    channels: &[bool],
    problem: impl Fn() -> Option<InputProblem> + Send + Sync + 'static,
) -> Result<(Lease, Writer), IoError> {
    if channels.len() != usize::from(config.channels) {
        return Err(IoError::InvalidInputRoutes);
    }
    if config
        .device_id
        .strip_prefix("asio:")
        .is_none_or(str::is_empty)
    {
        return Err(IoError::InvalidAudioDeviceId(config.device_id));
    }
    if config.channels == 0 {
        return Err(IoError::NoInputChannels);
    }
    if config.sample_rate == 0 {
        return Err(IoError::ZeroSetting {
            setting: "sample rate",
        });
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let _ = crate::midi_host_time();
    let mut registry = lock(&REGISTRY);
    if registry.active.is_some() {
        return Err(IoError::AudioDeviceUnavailable(config.device_id));
    }
    registry.serial = registry
        .serial
        .checked_add(1)
        .ok_or_else(|| IoError::AudioDeviceUnavailable(config.device_id.clone()))?;
    config.device_id = format!("{}:{}", config.device_id, registry.serial);
    let active = Arc::new(Active {
        config,
        channels: channels.to_owned(),
        check_problem: Mutex::new(Some(Box::new(problem))),
        session: Mutex::new(Session {
            alive: true,
            capture: None,
        }),
    });
    registry.active = Some(Arc::clone(&active));
    Ok((Lease(Arc::clone(&active)), Writer(active)))
}

pub(super) fn select(device_id: &str) -> Result<InputDevice, IoError> {
    let registry = lock(&REGISTRY);
    let active = registry
        .active
        .as_ref()
        .filter(|active| active.config.device_id == device_id)
        .ok_or_else(|| IoError::AudioDeviceUnavailable(device_id.to_owned()))?;
    Ok(InputDevice {
        config: active.config.clone(),
        device: Device::Asio(Arc::clone(active)),
    })
}

type CheckProblem = Box<dyn Fn() -> Option<InputProblem> + Send + Sync>;

pub(super) struct Active {
    config: InputConfig,
    channels: Vec<bool>,
    // Keep status polling off the mutex used to admit capture callbacks.
    check_problem: Mutex<Option<CheckProblem>>,
    session: Mutex<Session>,
}

struct Session {
    alive: bool,
    capture: Option<Capture>,
}

impl Active {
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

    pub(super) fn start(self: Arc<Self>, capture: Capture) -> Result<Stream, IoError> {
        let state = Arc::clone(&capture.state);
        if let Some(latency) = self.config.latency_frames {
            state.latency_frames.store(latency, Relaxed);
        }
        let mut session = lock(&self.session);
        if !session.alive || session.capture.is_some() || self.problem().is_some() {
            return Err(IoError::AudioDeviceUnavailable(
                self.config.device_id.clone(),
            ));
        }
        session.capture = Some(capture);
        drop(session);
        Ok(Stream {
            active: self,
            state,
            started: Instant::now(),
        })
    }
}

pub(super) struct Stream {
    active: Arc<Active>,
    state: Arc<State>,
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
        lock(&self.active.session).capture = None;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn config() -> InputConfig {
        InputConfig {
            device_id: "asio:synthetic".into(),
            device_name: "Synthetic input".into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_frames: Some(2),
            latency_frames: Some(3),
        }
    }

    #[test]
    fn selected_input_is_exclusive_and_scoped_to_its_running_output() {
        fn send<T: Send>() {}
        send::<super::super::Input>();
        send::<super::super::InputBlocks>();

        assert!(InputDevice::select("asio:synthetic").is_err());
        let (lease, mut writer) = register(config(), &[true, true], || None).unwrap();
        let id = lease.config().device_id.clone();
        assert!(InputDevice::select("asio:synthetic").is_err());
        assert!(register(config(), &[true, true], || None).is_err());
        let stale_selection = InputDevice::select(&id).unwrap();
        writer.process(Some(98), &[1.0, 2.0]);
        let (input, mut blocks) = InputDevice::select(&id).unwrap().start_blocks(16).unwrap();
        assert_eq!(blocks.available_frames(), 0);
        assert!(InputDevice::select(&id).unwrap().start_blocks(1).is_err());
        writer.process(Some(100), &[3.0, 4.0, 5.0, 6.0]);
        assert_eq!(input.status().latency_frames, Some(3));
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        assert_eq!(input.status().clock.unwrap().frame, 0);

        let barrier = Barrier::new(2);
        writer = std::thread::scope(|scope| {
            let barrier = &barrier;
            let writing = scope.spawn(move || {
                barrier.wait();
                for frame in 102..1000 {
                    writer.process(Some(frame), &[7.0, 8.0]);
                }
                writer
            });
            barrier.wait();
            let stopped = input.stop().unwrap();
            let buffered = blocks.available_frames();
            let writer = writing.join().unwrap();
            assert_eq!(blocks.available_frames(), buffered);
            assert!(stopped.next_frame >= buffered as u64);
            writer
        });

        let mut captured = [0.0; 32];
        assert!(blocks.read(&mut captured) >= 2);
        assert_eq!(captured[..4], [3.0, 4.0, 5.0, 6.0]);
        assert_eq!(blocks.read(&mut captured), 0);

        let (input, mut blocks) = InputDevice::select(&id).unwrap().start_blocks(8).unwrap();
        writer.process(Some(1000), &[9.0, 10.0]);
        drop(lease);
        assert!(InputDevice::select(&id).is_err());
        assert!(stale_selection.start_blocks(8).is_err());
        assert_eq!(
            input.stop().unwrap().problem,
            Some(InputProblem::DeviceUnavailable)
        );
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [9.0, 10.0]);

        let problem = Arc::new(Mutex::new(None));
        let health = Arc::clone(&problem);
        let (lease, mut failing) =
            register(config(), &[true, true], move || *lock(&health)).unwrap();
        let failed_id = &lease.config().device_id;
        let (input, mut blocks) = InputDevice::select(failed_id)
            .unwrap()
            .start_blocks(8)
            .unwrap();
        failing.process(Some(1000), &[11.0, 12.0]);
        assert_eq!(input.status().callbacks, 1);
        *lock(&problem) = Some(InputProblem::StreamInvalidated);
        assert_eq!(
            input.status().problem,
            Some(InputProblem::StreamInvalidated)
        );
        failing.process(Some(1001), &[13.0, 14.0]);
        assert_eq!(input.stop().unwrap().next_frame, 1);
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [11.0, 12.0]);
        assert!(
            InputDevice::select(failed_id)
                .unwrap()
                .start_blocks(8)
                .is_err()
        );
        drop(lease);

        let (lease, mut replacement) = register(config(), &[true, false], || None).unwrap();
        assert!(lease.0.accepts(super::super::InputChannels::Mono(0)));
        assert!(!lease.0.accepts(super::super::InputChannels::Mono(1)));
        assert!(
            !lease
                .0
                .accepts(super::super::InputChannels::Stereo(Default::default()))
        );
        assert_ne!(lease.config().device_id, id);
        assert!(InputDevice::select(&id).is_err());
        let (input, mut blocks) = InputDevice::select(&lease.config().device_id)
            .unwrap()
            .start_blocks(1)
            .unwrap();
        writer.process(Some(1001), &[11.0, 12.0]);
        assert_eq!(blocks.available_frames(), 0);
        replacement.process(Some(2000), &[13.0, 14.0]);
        drop(input);
        replacement.process(Some(2001), &[15.0, 16.0]);
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [13.0, 14.0]);
    }
}
