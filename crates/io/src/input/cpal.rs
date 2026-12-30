// SPDX-License-Identifier: AGPL-3.0-only

use super::capture::{Capture, State};
use super::{InputConfig, InputDevice, InputProblem, InputStatus};
use crate::{IoError, backend_error, midi_host_time};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    DeviceId, ErrorKind, FromSample, I24, Sample, SampleFormat, SizedSample, StreamInstant, U24,
};
use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

pub(super) struct Device {
    native: Box<cpal::Device>,
    config: cpal::SupportedStreamConfig,
}

pub(super) fn default_id() -> Option<String> {
    let device = cpal::default_host().default_input_device()?;
    device.id().ok().map(|id| id.to_string())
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
        device: super::Device::Native(Device {
            native: Box::new(native),
            config,
        }),
    })
}

pub(super) fn start(
    device: Device,
    _input: InputConfig,
    capture: Capture,
) -> Result<Stream, IoError> {
    let state = Arc::clone(&capture.state);
    let config = device
        .native
        .default_input_config()
        .map_err(|error| input_error("refresh input configuration", error))?;
    if config != device.config {
        return Err(IoError::InputConfigurationChanged);
    }
    let _ = midi_host_time();
    let stream_config = config.config();
    #[cfg(target_os = "linux")]
    let stream_config = match crate::cpal_audio::pulse_buffer(&_input.device_id) {
        Some(frames) => cpal::StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(frames),
            ..stream_config
        },
        None => stream_config,
    };
    macro_rules! build {
        ($sample:ty) => {
            build::<$sample>(&device, stream_config, capture)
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
    Ok(Stream {
        native: stream,
        state,
        started: Instant::now(),
    })
}

fn input_error(operation: &'static str, error: cpal::Error) -> IoError {
    if error.kind() == ErrorKind::PermissionDenied {
        IoError::InputPermissionDenied
    } else {
        backend_error(operation, error)
    }
}

fn build<T: SizedSample>(
    device: &Device,
    config: cpal::StreamConfig,
    mut capture: Capture,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let errors = Arc::clone(&capture.state);
    let channels = usize::from(device.config.channels());
    let sample_rate = f64::from(device.config.sample_rate());
    let mut clock = CallbackClock {
        #[cfg(target_os = "linux")]
        packet_timing: device
            .native
            .id()
            .is_ok_and(|id| id.host() == cpal::HostId::PulseAudio),
        #[cfg(windows)]
        packet_timing: device
            .native
            .id()
            .is_ok_and(|id| id.host() == cpal::HostId::Wasapi),
        ..Default::default()
    };
    device.native.build_input_stream(
        config,
        move |data: &[T], info| {
            let frames = data.len() / channels;
            let timestamp = info.timestamp();
            let delay = timestamp
                .callback
                .saturating_duration_since(timestamp.capture);
            let latency = (delay.as_secs_f64() * sample_rate).round() as u32;
            capture.state.latency_frames.store(latency, Relaxed);
            let start = clock.advance(timestamp.capture, frames, sample_rate);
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
    packet_timing: bool,
    previous: Option<(StreamInstant, usize)>,
    next: i64,
}

impl CallbackClock {
    fn advance(&mut self, capture: StreamInstant, frames: usize, rate: f64) -> Option<i64> {
        // PulseAudio's interpolated latency and WASAPI's packet QPC can jump
        // between adjacent buffers. Count delivered frames on these hosts.
        // WASAPI reports actual discontinuities separately via ErrorKind::Xrun.
        if !self.packet_timing
            && let Some((previous, previous_frames)) = self.previous
        {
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
    fn packet_timestamp_jitter_does_not_insert_silence_into_contiguous_pcm() {
        let mut clock = CallbackClock {
            packet_timing: true,
            ..Default::default()
        };
        let mut frame = 0;
        for (nanos, length) in [(0, 256), (0, 768), (60_000_000, 512), (55_000_000, 256)] {
            assert_eq!(
                clock.advance(StreamInstant::from_nanos(nanos), length, 48_000.0),
                Some(frame)
            );
            frame += length as i64;
        }
    }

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
