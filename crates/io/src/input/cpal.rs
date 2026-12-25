// SPDX-License-Identifier: AGPL-3.0-only

use super::capture::{Capture, State};
use super::{Input, InputConfig, InputDevice, InputMonitor, InputProblem, InputRoute, InputStatus};
use crate::{IoError, backend_error, midi_host_time};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    DeviceId, ErrorKind, FromSample, I24, InputCallbackInfo, Sample, SampleFormat, SizedSample,
    StreamInstant, U24,
};
use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

pub(super) struct Device {
    native: cpal::Device,
    config: cpal::SupportedStreamConfig,
}

pub(super) fn select(device_id: &str) -> Result<InputDevice, IoError> {
    let id: DeviceId = device_id
        .parse()
        .map_err(|_| IoError::InvalidAudioDeviceId(device_id.into()))?;
    if id.id().is_empty() {
        return Err(IoError::InvalidAudioDeviceId(device_id.into()));
    }
    let native = cpal::host_from_id(id.host())
        .map_err(|error| backend_error("select input host", error))?
        .device_by_id(&id)
        .ok_or_else(|| IoError::AudioDeviceUnavailable(device_id.into()))?;
    let name = native
        .description()
        .map_err(|error| backend_error("get input device name", error))?
        .name()
        .to_owned();
    let config = native
        .default_input_config()
        .map_err(|error| input_error("read default input configuration", error))?;
    if config.channels() == 0 {
        return Err(IoError::NoInputChannels);
    }
    Ok(InputDevice {
        config: InputConfig {
            device_id: device_id.into(),
            device_name: name,
            sample_rate: config.sample_rate(),
            channels: config.channels(),
            buffer_frames: None,
            latency_frames: None,
        },
        native: Device { native, config },
    })
}

pub(super) fn start(
    device: InputDevice,
    generation: u64,
    start_frame: u64,
    routes: Vec<InputRoute>,
    monitor: Option<InputMonitor>,
) -> Result<Input, IoError> {
    let capture = Capture::new(
        device.config.channels,
        generation,
        start_frame,
        routes,
        monitor,
    )?;
    let state = Arc::clone(&capture.state);
    let config = device
        .native
        .native
        .default_input_config()
        .map_err(|error| input_error("refresh input configuration", error))?;
    if config != device.native.config {
        return Err(IoError::InputConfigurationChanged);
    }
    let _ = midi_host_time();
    macro_rules! build {
        ($sample:ty) => {
            build::<$sample>(&device.native, capture)
        };
    }
    let stream = match config.sample_format() {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I24 => build!(I24),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U24 => build!(U24),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        _ => return Err(IoError::UnsupportedInputConfig),
    }
    .map_err(|error| input_error("open input stream", error))?;
    stream
        .play()
        .map_err(|error| input_error("start input stream", error))?;
    Ok(Input {
        stream: Stream {
            native: stream,
            state,
            started: Instant::now(),
        },
    })
}

fn input_error(operation: &'static str, error: cpal::Error) -> IoError {
    if error.kind() == ErrorKind::PermissionDenied {
        IoError::InputPermissionDenied
    } else {
        backend_error(operation, error)
    }
}

fn build<T: SizedSample>(device: &Device, mut capture: Capture) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let errors = Arc::clone(&capture.state);
    let channels = usize::from(device.config.channels());
    let sample_rate = f64::from(device.config.sample_rate());
    let mut clock = CallbackClock::default();
    device.native.build_input_stream(
        device.config.config(),
        move |data: &[T], info| {
            let frames = data.len() / channels;
            let timestamp = info.timestamp();
            let delay = timestamp
                .callback
                .saturating_duration_since(timestamp.capture);
            let latency = (delay.as_secs_f64() * sample_rate).round() as u32;
            capture.state.latency_frames.store(latency, Relaxed);
            let start = clock.next(info, frames, sample_rate);
            let host =
                midi_host_time().saturating_sub(delay.as_nanos().min(u128::from(u64::MAX)) as u64);
            capture.process_samples(start, Some(host), frames, Ok(data), f32::from_sample);
        },
        move |error| {
            let problem = match error.kind() {
                ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => {
                    InputProblem::DeviceUnavailable
                }
                ErrorKind::DeviceChanged | ErrorKind::StreamInvalidated => {
                    InputProblem::StreamInvalidated
                }
                ErrorKind::PermissionDenied => InputProblem::PermissionDenied,
                ErrorKind::RealtimeDenied => return,
                ErrorKind::Xrun => InputProblem::Overrun,
                _ => InputProblem::NativeRender,
            };
            errors.fail(problem);
        },
        Some(Duration::from_secs(2)),
    )
}

#[derive(Default)]
struct CallbackClock {
    previous: Option<(StreamInstant, usize)>,
    next: i64,
}

impl CallbackClock {
    fn next(&mut self, info: &InputCallbackInfo, frames: usize, rate: f64) -> Option<i64> {
        self.advance(info.timestamp().capture, frames, rate)
    }

    fn advance(&mut self, capture: StreamInstant, frames: usize, rate: f64) -> Option<i64> {
        if let Some((previous, previous_frames)) = self.previous {
            let elapsed = capture.checked_duration_since(previous)?;
            let elapsed_frames = (elapsed.as_secs_f64() * rate).round() as i64;
            let gap = elapsed_frames.saturating_sub(previous_frames as i64);
            // CPAL points at device capture time, which can be estimated by the host.
            if gap >= (previous_frames.max(frames) as i64 / 2).max(4) {
                self.next = self.next.saturating_add(gap);
            }
        }
        self.previous = Some((capture, frames));
        let start = self.next;
        self.next = self.next.saturating_add(frames as i64);
        Some(start)
    }
}

pub(super) struct Stream {
    native: cpal::Stream,
    state: Arc<State>,
    started: Instant,
}

impl Stream {
    pub(super) fn status(&self) -> InputStatus {
        if self.started.elapsed() >= Duration::from_secs(3) && self.state.status().callbacks == 0 {
            self.state.fail(InputProblem::StartupTimeout);
        }
        self.state.status()
    }

    pub(super) fn stop(self) -> Result<InputStatus, IoError> {
        let state = Arc::clone(&self.state);
        let _ = self.native.pause();
        drop(self);
        Ok(state.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimated_timestamps_ignore_small_jitter_but_preserve_device_gaps() {
        let mut clock = CallbackClock::default();
        let mut capture = |nanos| clock.advance(StreamInstant::from_nanos(nanos), 128, 48_000.0);
        assert_eq!(capture(0), Some(0));
        assert_eq!(capture(2_700_000), Some(128));
        assert_eq!(capture(8_033_333), Some(384));
        assert_eq!(capture(8_000_000), None);
    }
}
