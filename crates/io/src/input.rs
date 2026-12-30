// SPDX-License-Identifier: AGPL-3.0-only

use crate::{ChannelPair, IoError};
use ndms_recording::{AudioInput, MonitorInput};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
#[path = "input/core_audio.rs"]
mod backend;
#[cfg(any(target_os = "windows", target_os = "linux"))]
#[path = "input/cpal.rs"]
mod backend;
mod blocks;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
mod capture;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
mod monitor;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
mod shared;
pub use blocks::InputBlocks;
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub use shared::{InputPort, InputWriter, input_port};

#[cfg(any(target_os = "windows", test))]
pub(crate) mod asio;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputChannels {
    Mono(u16),
    Stereo(ChannelPair),
}

impl InputChannels {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    fn validate(self, channels: u16) -> Result<(), IoError> {
        match self {
            Self::Mono(channel) if channel >= channels => {
                Err(IoError::InputChannelOutOfRange { channel, channels })
            }
            Self::Mono(_) => Ok(()),
            Self::Stereo(pair) if pair.left.max(pair.right) >= channels => {
                Err(IoError::InputChannelOutOfRange {
                    channel: pair.left.max(pair.right),
                    channels,
                })
            }
            Self::Stereo(pair) if pair.left == pair.right => Err(IoError::DuplicateChannels),
            Self::Stereo(_) => Ok(()),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    fn frame<T: Copy>(self, source: &[T], convert: impl Fn(T) -> f32) -> [f32; 2] {
        match self {
            Self::Mono(channel) => {
                let sample = convert(source[usize::from(channel)]);
                [sample, sample]
            }
            Self::Stereo(pair) => [
                convert(source[usize::from(pair.left)]),
                convert(source[usize::from(pair.right)]),
            ],
        }
    }
}

pub struct InputRoute {
    /// Zero-based physical channel selection, in recording-route order.
    pub channels: InputChannels,
    pub sink: AudioInput,
}

pub struct InputMonitor {
    pub channels: InputChannels,
    pub sink: MonitorInput,
}

#[derive(Clone, Debug, Serialize)]
pub struct InputConfig {
    pub device_id: String,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_frames: Option<u32>,
    /// Device estimate in frames. Use calibrated values for round-trip compensation.
    pub latency_frames: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct InputClock {
    /// Raw recording timeline before latency compensation.
    pub frame: u64,
    /// Platform host clock in the same units as incoming MIDI timestamps.
    pub host_time: u64,
}

/// Output callback anchor for a take, optionally at the start of a count-in.
#[derive(Clone, Default)]
pub struct RecordingClock {
    host_time: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Rate of the count-in's frames when the input may run at another one.
    rate: Option<u32>,
    count_in: Option<ndms_realtime::CountInClock>,
    rolling_frame: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl RecordingClock {
    /// Start input on the first sample after the count-in, which moves while its tempo changes.
    pub fn after_count_in(mut self, count_in: impl Into<ndms_realtime::CountInClock>) -> Self {
        self.count_in = Some(count_in.into());
        self
    }

    /// Declare the output rate that this clock's positions count at. An input at another rate
    /// then places its own frames beside them, as `InputTime` maps them.
    pub fn at_rate(mut self, rate: u32) -> Self {
        self.rate = Some(rate);
        self
    }

    fn input_time(&self, input_rate: u32) -> ndms_recording::InputTime {
        ndms_recording::InputTime::new(self.rate.unwrap_or(input_rate), input_rate)
    }

    /// The take's first sample, counted from the first output sample that this clock started on.
    /// The output renders ahead of the input, so the input reaches a final value.
    pub(crate) fn frames_after_origin(&self) -> i64 {
        (self.count_in.as_ref()).map_or(0, |clock| clock.frames().try_into().unwrap_or(i64::MAX))
    }

    pub fn start(&self, host_time: u64) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        let _ = self
            .host_time
            .compare_exchange(0, host_time, Release, Relaxed);
    }

    pub(crate) fn start_rolling(&self, host_time: u64, frame: u64) -> bool {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        self.rolling_frame.store(frame.saturating_add(1), Relaxed);
        self.host_time
            .compare_exchange(0, host_time, Release, Relaxed)
            .is_ok()
    }

    /// Reject an outstanding rolling start before it reaches the output callback.
    pub fn cancel_rolling(&self) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        self.host_time
            .compare_exchange(0, u64::MAX, AcqRel, Acquire)
            .is_ok()
    }

    pub fn rolling_cancelled(&self) -> bool {
        self.host_time.load(std::sync::atomic::Ordering::Acquire) == u64::MAX
    }

    pub fn rolling_anchor(&self) -> Option<InputClock> {
        let host_time = self.host_time()?;
        let encoded = self
            .rolling_frame
            .load(std::sync::atomic::Ordering::Relaxed);
        Some(InputClock {
            frame: encoded.checked_sub(1)?,
            host_time,
        })
    }

    pub fn host_time(&self) -> Option<u64> {
        let host = self.host_time.load(std::sync::atomic::Ordering::Acquire);
        (host != 0 && host != u64::MAX).then_some(host)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum InputProblem {
    DeviceUnavailable = 1,
    StreamInvalidated = 2,
    CaptureClock = 3,
    NativeRender = 4,
    StartupTimeout = 5,
    PermissionDenied = 6,
    Overrun = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct InputStatus {
    /// First frame after the most recent native callback, including known device gaps.
    pub next_frame: u64,
    pub callbacks: u64,
    pub callback_frames: Option<u32>,
    pub latency_frames: Option<u32>,
    pub device_lost_frames: u64,
    pub monitor_dropped_frames: u64,
    pub clock: Option<InputClock>,
    pub problem: Option<InputProblem>,
    pub native_error: Option<i32>,
}

pub struct InputDevice {
    config: InputConfig,
    device: Device,
}

enum Device {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    Native(backend::Device),
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    Shared(std::sync::Arc<shared::Active>),
}

impl InputDevice {
    /// Inspects the current system default input. It opens and requests as little as `select`.
    pub fn select_default() -> Result<Self, IoError> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            backend::select(&backend::default_id().ok_or(IoError::NoDefaultInput)?)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err(IoError::InputUnsupported)
        }
    }

    /// Inspects the specified device without creating an input stream or requesting permission.
    pub fn select(device_id: &str) -> Result<Self, IoError> {
        #[cfg(any(target_os = "windows", test))]
        if device_id.starts_with("asio:") {
            return asio::select(device_id);
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            backend::select(device_id)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = device_id;
            Err(IoError::InputUnsupported)
        }
    }

    /// Request microphone permission after the user explicitly chooses Record.
    /// The result may be delivered on a system dispatch queue.
    pub fn request_permission(callback: impl FnOnce(Result<(), IoError>) + Send + 'static) {
        #[cfg(target_os = "macos")]
        backend::request_permission(callback);
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        callback(Ok(()));
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        callback(Err(IoError::InputUnsupported));
    }

    pub fn config(&self) -> &InputConfig {
        &self.config
    }

    /// Call only after the user explicitly starts recording. May trigger the system input prompt.
    /// `start_frame` counts in this input's frames.
    pub fn start(
        self,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
    ) -> Result<Input, IoError> {
        self.start_recording(generation, start_frame, routes, monitor, None)
    }

    pub fn start_recording(
        self,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
        output_clock: Option<RecordingClock>,
    ) -> Result<Input, IoError> {
        self.start_recording_inner(
            generation,
            start_frame,
            routes,
            monitor,
            output_clock,
            false,
        )
    }

    /// A Session slot can share its ASIO output's already-running input callback.
    pub fn start_session_recording(
        self,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
        output_clock: Option<RecordingClock>,
    ) -> Result<Input, IoError> {
        if routes.len() != 1 {
            return Err(IoError::InvalidInputRoutes);
        }
        self.start_recording_inner(generation, start_frame, routes, monitor, output_clock, true)
    }

    fn start_recording_inner(
        self,
        generation: u64,
        start_frame: u64,
        routes: Vec<InputRoute>,
        monitor: Option<InputMonitor>,
        output_clock: Option<RecordingClock>,
        share_session: bool,
    ) -> Result<Input, IoError> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
        {
            if let Device::Shared(active) = &self.device
                && (routes.iter().any(|r| !active.accepts(r.channels))
                    || monitor
                        .as_ref()
                        .is_some_and(|m| !active.accepts(m.channels)))
            {
                return Err(IoError::InvalidInputRoutes);
            }
            let capture = capture::Capture::new(
                self.config.channels,
                generation,
                start_frame,
                routes,
                monitor,
            )?;
            self.start_timed_capture(capture, output_clock, share_session)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux", test)))]
        {
            let _ = (
                generation,
                start_frame,
                routes,
                monitor,
                output_clock,
                share_session,
            );
            Err(IoError::InputUnsupported)
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    fn start_timed_capture(
        self,
        mut capture: capture::Capture,
        output_clock: Option<RecordingClock>,
        share_session: bool,
    ) -> Result<Input, IoError> {
        if let Some(clock) = output_clock {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            crate::midi_host_delta_frames(0, 0, self.config.sample_rate)?;
            capture.sync_to_output(clock, self.config.sample_rate);
        }
        self.start_capture(capture, share_session)
    }

    /// Start recording all physical channels as interleaved frames.
    /// Call only after the user explicitly starts recording.
    pub fn start_blocks(self, capacity_frames: usize) -> Result<(Input, InputBlocks), IoError> {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
        {
            let channels = self.config.channels;
            let (producer, blocks) = blocks::channel(channels, capacity_frames)?;
            let input =
                self.start_capture(capture::Capture::with_blocks(channels, producer), false)?;
            Ok((input, blocks))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux", test)))]
        {
            let _ = capacity_frames;
            Err(IoError::InputUnsupported)
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    fn start_capture(
        self,
        capture: capture::Capture,
        _share_session: bool,
    ) -> Result<Input, IoError> {
        let stream = match self.device {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            Device::Native(device) => Stream::Native(backend::start(device, self.config, capture)?),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
            Device::Shared(device) => Stream::Shared(device.start(capture, _share_session)?),
        };
        Ok(Input { stream })
    }
}

pub struct Input {
    stream: Stream,
}

enum Stream {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    Native(backend::Stream),
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
    Shared(shared::Stream),
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux", test)))]
    Unavailable(std::convert::Infallible),
}

impl Input {
    pub fn status(&self) -> InputStatus {
        match &self.stream {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            Stream::Native(stream) => stream.status(),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
            Stream::Shared(stream) => stream.status(),
            #[cfg(not(any(
                target_os = "macos",
                target_os = "windows",
                target_os = "linux",
                test
            )))]
            Stream::Unavailable(never) => match *never {},
        }
    }

    /// Stop and release the native producer before finalizing the recorder.
    pub fn stop(self) -> Result<InputStatus, IoError> {
        match self.stream {
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            Stream::Native(stream) => stream.stop(),
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
            Stream::Shared(stream) => Ok(stream.stop()),
            #[cfg(not(any(
                target_os = "macos",
                target_os = "windows",
                target_os = "linux",
                test
            )))]
            Stream::Unavailable(never) => match never {},
        }
    }
}
