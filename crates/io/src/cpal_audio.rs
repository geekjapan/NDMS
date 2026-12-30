// SPDX-License-Identifier: AGPL-3.0-only

use crate::{
    AudioDeviceInfo, Counters, IoError, MonitorEndpoint, OutputConfig, OutputProblem,
    OutputSettings, backend_error,
    cpal_startup::{Startup, try_layouts},
    output_channels::{MAX_OUTPUT_CHANNELS, cpal_layouts},
    write_output,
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

#[cfg(target_os = "linux")]
fn alsa_raw_target(id: &DeviceId) -> Option<DeviceId> {
    if id.host() != cpal::HostId::Alsa {
        return None;
    }
    let suffix = id.id().strip_prefix("plughw:")?;
    Some(DeviceId::new(id.host(), format!("hw:{suffix}")))
}

fn alsa_hardware_width(id: &DeviceId) -> Option<u16> {
    #[cfg(target_os = "linux")]
    {
        let raw = alsa_raw_target(id)?;
        cpal::host_from_id(raw.host())
            .ok()?
            .device_by_id(&raw)?
            .supported_output_configs()
            .ok()?
            .filter(|config| !config.sample_format().is_dsd())
            .map(|config| config.channels())
            .max()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        None
    }
}

fn output_channel_limit(
    id: &DeviceId,
    native_channels: Option<u16>,
    hardware_channels: Option<u16>,
    settings: Option<&OutputSettings>,
) -> u16 {
    #[cfg(target_os = "linux")]
    {
        match id.host() {
            // PulseAudio advertises remixable stream widths even on a two-channel sink.
            cpal::HostId::PulseAudio => {
                return native_channels.unwrap_or(0).min(MAX_OUTPUT_CHANNELS);
            }
            // ALSA plugins can remix all 64 advertised lanes into a stereo device.
            cpal::HostId::Alsa if !id.id().starts_with("hw:") => {
                if let Some(channels) = hardware_channels {
                    return channels.min(MAX_OUTPUT_CHANNELS);
                }
                let requested = settings.map_or(0, |settings| {
                    [Some(settings.pair), settings.cue_pair]
                        .into_iter()
                        .flatten()
                        .map(|pair| pair.left.max(pair.right).saturating_add(1))
                        .max()
                        .unwrap_or(0)
                });
                return native_channels
                    .unwrap_or(0)
                    .max(requested)
                    .min(MAX_OUTPUT_CHANNELS);
            }
            _ => {}
        }
    }
    let _ = (id, native_channels, hardware_channels, settings);
    MAX_OUTPUT_CHANNELS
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
        let default_channels = output.as_ref().map(SupportedStreamConfig::channels);
        let limit = output_channel_limit(&id, default_channels, alsa_hardware_width(&id), None);
        let output_channels = device
            .supported_output_configs()
            .into_iter()
            .flatten()
            .filter(|config| !config.sample_format().is_dsd())
            .map(|config| config.channels())
            .chain(
                output
                    .filter(|config| !config.sample_format().is_dsd())
                    .map(|config| config.channels()),
            )
            .filter(|&channels| channels != 0 && channels <= limit)
            .max();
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

/// The buffers to try, as miniaudio treats `periodSizeInFrames` (MiniaudioDriver.cpp:96): ask for
/// a size near the chosen one, then let the device choose. The Windows mixer reports only its own
/// period, and accepts any larger buffer.
fn buffer_requests(
    requested: Option<u32>,
    supported: &SupportedBufferSize,
    mixer_period: bool,
) -> impl Iterator<Item = BufferSize> + use<> {
    let nearest = requested.map(|frames| match *supported {
        SupportedBufferSize::Range { min, max } if !mixer_period => {
            frames.clamp(min.max(1), max.max(min).max(1))
        }
        _ => frames,
    });
    nearest
        .map(BufferSize::Fixed)
        .into_iter()
        .chain([BufferSize::Default])
}

/// The largest callback to expect, for the plug-in queues. The Windows client can hand over its
/// whole ring at once: two mixer periods and a margin, or the requested buffer if that is larger.
fn prepared_frames(
    requested: Option<u32>,
    supported: &SupportedBufferSize,
    mixer_period: bool,
) -> Option<u32> {
    match *supported {
        SupportedBufferSize::Range { min: period, .. } if mixer_period => {
            Some(requested.unwrap_or(0).max(period.saturating_mul(3)))
        }
        _ => match buffer_requests(requested, supported, mixer_period).next() {
            Some(BufferSize::Fixed(frames)) => Some(frames),
            _ => None,
        },
    }
}

pub(crate) struct Device {
    native: cpal::Device,
    layouts: Vec<SupportedStreamConfig>,
    requested_buffer: Option<u32>,
}

// Allocate once at startup so retries and the callback handoff only move a pointer.
pub(super) type Render = Box<(AudioEndpoint, MonitorEndpoint)>;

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
        let id = native
            .id()
            .map_err(|error| backend_error("get device ID", error))?;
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
        let limit = output_channel_limit(
            &id,
            Some(preferred.channels()),
            alsa_hardware_width(&id),
            Some(settings),
        );
        let allows_pcm =
            |channels: u16, format: SampleFormat| channels <= limit && !format.is_dsd();
        let supports = |config: &SupportedStreamConfig| {
            allows_pcm(config.channels(), config.sample_format())
                && config.sample_rate() == sample_rate
                && settings.stream_pairs(config.channels()).is_ok()
        };
        let default = supports(&preferred).then_some(preferred);
        let formats = match native.supported_output_configs() {
            Ok(formats) => formats.collect::<Vec<_>>(),
            Err(_) if default.is_some() => Vec::new(),
            Err(error) => return Err(backend_error("get output configurations", error)),
        };
        let channels = formats
            .iter()
            .filter(|format| allows_pcm(format.channels(), format.sample_format()))
            .map(|format| format.channels())
            .chain(
                allows_pcm(preferred.channels(), preferred.sample_format())
                    .then_some(preferred.channels()),
            )
            .max()
            .ok_or(IoError::UnsupportedOutputConfig)?;
        let compatible = formats
            .iter()
            .copied()
            .filter_map(|format| format.try_with_sample_rate(sample_rate))
            .filter(supports);
        let layouts = cpal_layouts(default, compatible, |config| {
            (
                config.channels(),
                config.sample_format() != preferred.sample_format(),
                config.sample_format() != SampleFormat::F32,
            )
        });
        let Some(widest) = layouts.first().copied() else {
            settings.stream_pairs(channels)?;
            return Err(IoError::UnsupportedOutputConfig);
        };
        let (pair, cue_pair) = settings.stream_pairs(widest.channels())?;
        Ok((
            Self {
                native,
                layouts,
                requested_buffer: settings.buffer_frames,
            },
            OutputConfig {
                device_id: id.to_string(),
                device_name,
                sample_rate,
                channels: widest.channels(),
                pair,
                cue_pair,
                buffer_frames: prepared_frames(
                    settings.buffer_frames,
                    widest.buffer_size(),
                    cfg!(windows),
                ),
                latency_frames: None,
                sample_format: widest.sample_format().to_string(),
            },
        ))
    }

    pub(crate) fn start(
        self,
        config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: &mut Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), (IoError, Option<Render>)> {
        let requested = self.requested_buffer;
        #[cfg(target_os = "linux")]
        let requested = requested.or_else(|| pulse_buffer(&config.device_id));
        let layouts = self
            .layouts
            .iter()
            .flat_map(|&format| {
                buffer_requests(requested, format.buffer_size(), cfg!(windows))
                    .map(move |buffer| (format, buffer))
            })
            .collect::<Vec<_>>();
        let start = |(format, buffer), counters, renderer| {
            let (mut stream, config) = match self.open(&config, format, buffer, counters) {
                Ok(result) => result,
                Err(error) => return Err((error, Some(renderer))),
            };
            stream.startup.attach(renderer)?;
            Ok((stream, config))
        };
        let (stream, config) = try_layouts(&layouts, Box::new((endpoint, monitor)), start)?;
        *counters = Arc::clone(&stream.startup.counters);
        Ok((stream, config))
    }

    fn open(
        &self,
        config: &OutputConfig,
        format: SupportedStreamConfig,
        buffer: BufferSize,
        counters: Arc<Counters>,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let mut config = config.clone();
        config.channels = format.channels();
        config.pair = config.pair.at_width(config.channels);
        config.cue_pair = config.cue_pair.map(|pair| pair.at_width(config.channels));
        config.sample_format = format.sample_format().to_string();
        let mut stream_config = format.config();
        stream_config.buffer_size = buffer;

        // A failed open must leave the endpoint available for the fallback.
        let (startup, render) = Startup::new(counters);
        let shared_config = config.clone();
        macro_rules! build {
            ($sample:ty) => {
                self.build::<$sample>(
                    stream_config,
                    shared_config,
                    Arc::clone(&startup.counters),
                    render,
                )
            };
        }
        let stream = match format.sample_format() {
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

        config.buffer_frames = stream.buffer_size().ok().filter(|frames| *frames != 0);
        stream
            .play()
            .map_err(|error| backend_error("start output", error))?;
        Ok((
            Stream {
                native: stream,
                startup,
            },
            config,
        ))
    }

    fn build<T>(
        &self,
        stream_config: StreamConfig,
        config: OutputConfig,
        counters: Arc<Counters>,
        mut render: rtrb::Consumer<Render>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<f32>,
    {
        let errors = Arc::clone(&counters);
        let mut active = None;
        self.native.build_output_stream(
            stream_config,
            move |output: &mut [T], info| {
                if active.is_none() {
                    active = render.pop().ok();
                }
                let Some((endpoint, monitor)) = active.as_deref_mut() else {
                    output.fill(pcm_sample::<T>(0.0));
                    return;
                };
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
                    endpoint,
                    output,
                    &config,
                    &counters,
                    monitor,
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

pub(crate) struct Stream {
    native: cpal::Stream,
    startup: Startup<Render>,
}

impl Stream {
    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        self.startup.problem()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.native.pause();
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

    #[cfg(target_os = "linux")]
    #[test]
    fn device_channel_limits_keep_automatic_aliases_at_their_default_width() {
        use crate::ChannelPair;

        let pulse = DeviceId::new(cpal::HostId::PulseAudio, "test");
        let alsa_alias = DeviceId::new(cpal::HostId::Alsa, "default");
        let alsa_plug = DeviceId::new(cpal::HostId::Alsa, "plughw:CARD=test,DEV=0");
        let alsa_raw = DeviceId::new(cpal::HostId::Alsa, "hw:CARD=test,DEV=0");
        assert_eq!(alsa_raw_target(&alsa_plug), Some(alsa_raw.clone()));
        assert_eq!(alsa_raw_target(&alsa_alias), None);
        let explicit = OutputSettings {
            cue_pair: Some(ChannelPair { left: 8, right: 9 }),
            ..Default::default()
        };
        assert_eq!(
            output_channel_limit(&pulse, Some(2), None, Some(&explicit)),
            2
        );
        assert_eq!(output_channel_limit(&pulse, Some(1), None, None), 1);
        assert_eq!(output_channel_limit(&alsa_alias, Some(2), None, None), 2);
        assert_eq!(
            output_channel_limit(&alsa_alias, Some(2), None, Some(&explicit)),
            10
        );
        assert_eq!(output_channel_limit(&alsa_raw, Some(2), None, None), 64);
        assert_eq!(output_channel_limit(&alsa_plug, Some(2), Some(8), None), 8);
        assert_eq!(
            output_channel_limit(&alsa_plug, Some(2), Some(8), Some(&explicit)),
            8
        );
    }

    // MiniaudioDriver.cpp:96 passes the size as `periodSizeInFrames`, and :141 reports the period
    // that the device then uses.
    #[test]
    fn f0035_f0038_requested_buffer_never_rules_out_a_device() {
        let mixer = SupportedBufferSize::Range { min: 480, max: 480 };
        let requests = |requested, supported: &_, mixer_period| {
            buffer_requests(requested, supported, mixer_period).collect::<Vec<_>>()
        };
        for frames in [64, 256, 2048] {
            assert_eq!(
                requests(Some(frames), &mixer, true),
                [BufferSize::Fixed(frames), BufferSize::Default]
            );
        }
        assert_eq!(requests(None, &mixer, true), [BufferSize::Default]);
        assert_eq!(prepared_frames(None, &mixer, true), Some(1440));
        assert_eq!(prepared_frames(Some(64), &mixer, true), Some(1440));
        assert_eq!(prepared_frames(Some(2048), &mixer, true), Some(2048));

        let card = SupportedBufferSize::Range { min: 96, max: 1024 };
        for (requested, nearest) in [(64, 96), (256, 256), (2048, 1024)] {
            assert_eq!(
                requests(Some(requested), &card, false),
                [BufferSize::Fixed(nearest), BufferSize::Default]
            );
            assert_eq!(
                prepared_frames(Some(requested), &card, false),
                Some(nearest)
            );
        }
        assert_eq!(prepared_frames(None, &card, false), None);
        let unknown = SupportedBufferSize::Unknown;
        assert_eq!(prepared_frames(Some(256), &unknown, false), Some(256));
        assert_eq!(prepared_frames(None, &unknown, true), None);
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
