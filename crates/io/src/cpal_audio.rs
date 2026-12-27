// SPDX-License-Identifier: AGPL-3.0-only

use crate::{
    AudioDeviceInfo, Counters, IoError, MonitorEndpoint, OutputConfig, OutputProblem,
    OutputSettings, backend_error, verify_setting, write_output,
};
use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, I24, Sample, SampleFormat, SizedSample,
    StreamConfig, SupportedBufferSize, SupportedStreamConfig, U24,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use ndms_realtime::AudioEndpoint;
use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    time::Duration,
};

// PulseAudio can buffer several seconds by default. A 1024-frame fragment
// is about 21 ms at 48 kHz and fits comfortably inside the capture ring.
#[cfg(target_os = "linux")]
pub(crate) fn pulse_buffer(device_id: &str) -> Option<u32> {
    device_id
        .parse::<DeviceId>()
        .is_ok_and(|id| id.host() == cpal::HostId::PulseAudio)
        .then_some(1024)
}

pub(crate) fn enumerate() -> Result<Vec<AudioDeviceInfo>, IoError> {
    let default = cpal::default_host();
    let default_input = default.default_input_device().and_then(|dev| dev.id().ok());
    let default_output = default
        .default_output_device()
        .and_then(|dev| dev.id().ok());
    let primary = default.devices();
    let secondary = cpal::available_hosts()
        .into_iter()
        .filter(|host| *host != default.id())
        .filter_map(|host| cpal::host_from_id(host).ok()?.devices().ok())
        .flatten();
    let primary_error = primary.as_ref().err().cloned();
    let mut devices = primary.into_iter().flatten().chain(secondary).peekable();
    if devices.peek().is_none()
        && let Some(error) = primary_error
    {
        return Err(backend_error("enumeration", error));
    }
    let mut result = Vec::new();
    for device in devices {
        let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        let input = device.default_input_config().ok();
        let output = device.default_output_config().ok();
        let output_channels = device
            .supported_output_configs()
            .ok()
            .and_then(|configs| configs.map(|config| config.channels()).max())
            .or_else(|| output.as_ref().map(SupportedStreamConfig::channels));
        result.push(AudioDeviceInfo {
            is_default_input: Some(&id) == default_input.as_ref(),
            is_default_output: Some(&id) == default_output.as_ref(),
            id: id.to_string(),
            name: description.name().to_owned(),
            input_channels: input.as_ref().map(SupportedStreamConfig::channels),
            output_channels,
            sample_rate: output.or(input).map(|config| config.sample_rate()),
            buffer_frames: None,
        });
    }
    result.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

pub(crate) struct Device {
    native: cpal::Device,
    stream_config: StreamConfig,
    sample_format: SampleFormat,
}

impl Device {
    pub(crate) fn prepare(settings: &OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        let native = match &settings.device_id {
            Some(selected) => {
                let id = selected
                    .parse::<DeviceId>()
                    .map_err(|_| IoError::InvalidAudioDeviceId(selected.clone()))?;
                if id.id().is_empty() {
                    return Err(IoError::InvalidAudioDeviceId(selected.clone()));
                }
                cpal::host_from_id(id.host())
                    .map_err(|error| backend_error("select backend", error))?
                    .device_by_id(&id)
                    .ok_or_else(|| IoError::AudioDeviceUnavailable(selected.clone()))?
            }
            None => cpal::default_host()
                .default_output_device()
                .ok_or(IoError::NoDefaultOutput)?,
        };
        let device_id = native
            .id()
            .map_err(|error| backend_error("get device ID", error))?
            .to_string();
        let device_name = native
            .description()
            .map_err(|error| backend_error("get device name", error))?
            .name()
            .to_owned();
        let preferred = native.default_output_config().map_err(|error| {
            #[cfg(target_os = "linux")]
            if settings.device_id.is_none() && error.kind() == ErrorKind::DeviceNotAvailable {
                return IoError::NoDefaultOutput;
            }
            backend_error("get default configuration", error)
        })?;
        let sample_rate = settings.sample_rate.unwrap_or(preferred.sample_rate());
        let supports = |channels: u16, format: SampleFormat, range: &SupportedBufferSize| {
            settings.validate_channels(channels).is_ok()
                && !format.is_dsd()
                && settings.buffer_frames.is_none_or(|requested| match range {
                    SupportedBufferSize::Range { min, max } => (*min..=*max).contains(&requested),
                    SupportedBufferSize::Unknown => true,
                })
        };
        let config = if preferred.sample_rate() == sample_rate
            && supports(
                preferred.channels(),
                preferred.sample_format(),
                preferred.buffer_size(),
            ) {
            preferred
        } else {
            let formats = native
                .supported_output_configs()
                .map_err(|error| backend_error("get output configurations", error))?
                .collect::<Vec<_>>();
            let max_channels = formats
                .iter()
                .map(|format| format.channels())
                .max()
                .unwrap_or(0);
            settings.validate_channels(max_channels.max(preferred.channels()))?;

            formats
                .into_iter()
                .filter(|format| {
                    supports(
                        format.channels(),
                        format.sample_format(),
                        format.buffer_size(),
                    )
                })
                .filter_map(|format| format.try_with_sample_rate(sample_rate))
                .min_by_key(|format| {
                    (
                        format.sample_format() != preferred.sample_format(),
                        format.sample_format() != SampleFormat::F32,
                        format.channels(),
                    )
                })
                .ok_or(IoError::UnsupportedOutputConfig)?
        };
        let sample_format = config.sample_format();
        let mut stream_config = config.config();
        let requested = settings.buffer_frames;
        #[cfg(target_os = "linux")]
        let requested = requested.or_else(|| pulse_buffer(&device_id));
        if let Some(frames) = requested {
            stream_config.buffer_size = BufferSize::Fixed(frames);
        }
        Ok((
            Self {
                native,
                stream_config,
                sample_format,
            },
            OutputConfig {
                device_id,
                device_name,
                sample_rate,
                channels: config.channels(),
                pair: settings.pair,
                cue_pair: settings.cue_pair,
                buffer_frames: settings.buffer_frames,
                latency_frames: None,
                sample_format: sample_format.to_string(),
            },
        ))
    }

    pub(crate) fn start(
        self,
        mut config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let shared_config = config.clone();
        macro_rules! build {
            ($sample:ty) => {
                self.build::<$sample>(shared_config, endpoint, counters, monitor)
            };
        }
        let stream = match self.sample_format {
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
            _ => return Err(IoError::UnsupportedOutputConfig),
        }
        .map_err(|error| backend_error("open output", error))?;

        let actual = stream.buffer_size().ok().filter(|frames| *frames != 0);
        if let Some(requested) = config.buffer_frames {
            verify_setting("buffer frames", Some(requested), actual)?;
        }
        config.buffer_frames = actual;
        stream
            .play()
            .map_err(|error| backend_error("start output", error))?;
        Ok((Stream(stream), config))
    }

    fn build<T>(
        &self,
        config: OutputConfig,
        mut endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        mut monitor: MonitorEndpoint,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<f32>,
    {
        let errors = Arc::clone(&counters);
        self.native.build_output_stream(
            self.stream_config,
            move |output: &mut [T], info| {
                let time = info.timestamp();
                let delay = time.playback.saturating_duration_since(time.callback);
                let frames = (delay.as_secs_f64() * f64::from(config.sample_rate)).round() as u32;
                counters.latency_frames.store(frames, Relaxed);
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                counters.callback_host_time.store(
                    crate::midi_host_time()
                        .saturating_add(delay.as_nanos().min(u128::from(u64::MAX)) as u64),
                    Relaxed,
                );
                write_output(
                    &mut endpoint,
                    output,
                    &config,
                    &counters,
                    &mut monitor,
                    pcm_sample::<T>,
                );
            },
            move |error| match error.kind() {
                ErrorKind::Xrun => {
                    errors.notify_xrun();
                    errors.error_count.fetch_add(1, Relaxed);
                }
                ErrorKind::RealtimeDenied => {
                    errors.error_count.fetch_add(1, Relaxed);
                }
                ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => {
                    errors.invalidate(OutputProblem::DeviceUnavailable);
                }
                ErrorKind::DeviceChanged => errors.invalidate(OutputProblem::DeviceChanged),
                ErrorKind::StreamInvalidated => errors.invalidate(OutputProblem::StreamInvalidated),
                ErrorKind::PermissionDenied => errors.invalidate(OutputProblem::PermissionDenied),
                _ => errors.invalidate(OutputProblem::Backend),
            },
            Some(Duration::from_secs(2)),
        )
    }
}

fn pcm_sample<T: SizedSample + FromSample<f32>>(sample: f32) -> T {
    // dasp integer conversions require positive full scale to be strictly below 1.0.
    let sample = if sample == 1.0 && !T::FORMAT.is_float() {
        f32::from_bits(1.0f32.to_bits() - 1)
    } else {
        sample
    };
    Sample::from_sample(sample)
}

pub(crate) struct Stream(cpal::Stream);

impl Stream {
    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        // Disconnection is delivered by CPAL's error callback.
        None
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn server_buffer_is_bounded_only_for_pulse() {
        assert_eq!(pulse_buffer("pulseaudio:ndms"), Some(1024));
        assert_eq!(pulse_buffer("alsa:pulse"), None);
        assert_eq!(pulse_buffer("alsa:default"), None);
    }

    #[test]
    fn pcm_signed_unsigned_and_float_scales() {
        assert_eq!(pcm_sample::<i16>(1.0), i16::MAX);
        assert_eq!(pcm_sample::<i16>(-1.0), i16::MIN);
        assert_eq!(pcm_sample::<u16>(0.0), 32_768);
        assert_eq!(pcm_sample::<u16>(1.0), u16::MAX);
        assert_eq!(pcm_sample::<f32>(1.0), 1.0);
    }
}
