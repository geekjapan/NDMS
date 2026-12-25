// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(target_os = "macos")]
mod core_audio;
#[cfg(not(target_os = "macos"))]
mod cpal_audio;
mod input;
mod midi;
mod monitor;
pub use input::{
    Input, InputChannels, InputClock, InputConfig, InputDevice, InputMonitor, InputProblem,
    InputRoute, InputStatus,
};
pub use monitor::OutputMonitor;
use monitor::{MonitorControl, MonitorEndpoint};

#[cfg(target_os = "macos")]
use core_audio as audio;
#[cfg(not(target_os = "macos"))]
use cpal_audio as audio;
pub use midi::*;

use ndms_engine::{RenderError, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum IoError {
    #[error("native audio input is unavailable on this platform")]
    InputUnsupported,
    #[error("macOS microphone capture requires a packaged app with NSMicrophoneUsageDescription")]
    InputUsageDescriptionMissing,
    #[error("the operating system denied audio input access")]
    InputPermissionDenied,
    #[error("the input device configuration changed; select it again")]
    InputConfigurationChanged,
    #[error("the device supplied an unsupported input PCM format")]
    UnsupportedInputConfig,
    #[error("the device supplied an unsupported input buffer capacity")]
    InputBufferSize,
    #[error("selected device exposes no input channels")]
    NoInputChannels,
    #[error("input requires between one and 256 recording routes")]
    InvalidInputRoutes,
    #[error("input channel {channel} is outside a {channels}-channel stream")]
    InputChannelOutOfRange { channel: u16, channels: u16 },
    #[error("the output monitor command queue is full")]
    MonitorBusy,
    #[error("monitor gain must be finite and between zero and one")]
    InvalidMonitorGain,
    #[error("no default audio output device")]
    NoDefaultOutput,
    #[error("audio device {0} is unavailable")]
    AudioDeviceUnavailable(String),
    #[error("invalid audio device ID {0:?}")]
    InvalidAudioDeviceId(String),
    #[error("left and right require different channels")]
    DuplicateChannels,
    #[error("output channels {pair:?} are outside a {channels}-channel stream")]
    ChannelOutOfRange { pair: ChannelPair, channels: u16 },
    #[error("{setting} must be greater than zero")]
    ZeroSetting { setting: &'static str },
    #[error("audio output uses {actual} for {setting}, requested {requested}")]
    SettingMismatch {
        setting: &'static str,
        requested: u32,
        actual: u32,
    },
    #[error("could not determine the audio device's {0}")]
    UnknownSetting(&'static str),
    #[error("audio device has no supported PCM output configuration")]
    UnsupportedOutputConfig,
    #[error("audio {operation} failed: {detail}")]
    AudioBackend {
        operation: &'static str,
        detail: String,
    },
    #[error("could not prepare audio output: {0}")]
    Render(#[from] RenderError),
    #[error("MIDI {operation} failed with OSStatus {status}")]
    MidiBackend {
        operation: &'static str,
        status: i32,
    },
    #[error("MIDI {operation} failed: {detail}")]
    PortableMidiBackend {
        operation: &'static str,
        detail: String,
    },
    #[error("the MIDI backend cannot transmit this packet type")]
    MidiUnsupportedMessage,
    #[error("the MIDI backend cannot schedule future output")]
    MidiScheduledOutputUnsupported,
    #[error("MIDI port {0} is unavailable")]
    MidiPortUnavailable(i32),
    #[error("macOS host timebase is unavailable")]
    HostTimebaseUnavailable,
    #[error("MIDI event must contain one complete Universal MIDI Packet")]
    InvalidMidiEvent,
}

fn backend_error(operation: &'static str, error: impl std::fmt::Display) -> IoError {
    IoError::AudioBackend {
        operation,
        detail: error.to_string(),
    }
}

/// Zero-based physical output channel indices for the stereo signal.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChannelPair {
    pub left: u16,
    pub right: u16,
}

impl Default for ChannelPair {
    fn default() -> Self {
        Self { left: 0, right: 1 }
    }
}

impl ChannelPair {
    fn validate(self, channels: u16) -> Result<(), IoError> {
        if self.left == self.right {
            return Err(IoError::DuplicateChannels);
        }
        if self.left >= channels || self.right >= channels {
            return Err(IoError::ChannelOutOfRange {
                pair: self,
                channels,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct OutputSettings {
    pub device_id: Option<String>,
    pub sample_rate: Option<u32>,
    pub buffer_frames: Option<u32>,
    pub pair: ChannelPair,
}

impl OutputSettings {
    fn validate(&self) -> Result<(), IoError> {
        if self.pair.left == self.pair.right {
            return Err(IoError::DuplicateChannels);
        }
        if self.sample_rate == Some(0) {
            return Err(IoError::ZeroSetting {
                setting: "sample rate",
            });
        }
        if self.buffer_frames == Some(0) {
            return Err(IoError::ZeroSetting {
                setting: "buffer frames",
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default_output: bool,
    pub is_default_input: bool,
    pub input_channels: Option<u16>,
    pub output_channels: Option<u16>,
    pub sample_rate: Option<u32>,
    pub buffer_frames: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceInventory {
    pub audio: Vec<AudioDeviceInfo>,
    pub midi: MidiInventory,
}

pub fn enumerate() -> Result<DeviceInventory, IoError> {
    Ok(DeviceInventory {
        audio: audio::enumerate()?,
        midi: midi::enumerate()?,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct OutputConfig {
    pub device_id: String,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub pair: ChannelPair,
    pub buffer_frames: Option<u32>,
    /// Backend estimate in frames. Loopback latency can differ.
    pub latency_frames: Option<u32>,
    pub sample_format: String,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum OutputProblem {
    DeviceUnavailable = 1,
    DeviceChanged = 2,
    StreamInvalidated = 3,
    Backend = 4,
    PermissionDenied = 5,
    ReconnectFailed = 6,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct OutputStatus {
    pub needs_reconnect: bool,
    pub problem: Option<OutputProblem>,
    pub callback_count: u64,
    pub error_count: u64,
    pub callback_frames: Option<u32>,
    pub latency_frames: Option<u32>,
}

#[derive(Default)]
struct Counters {
    problem: AtomicU8,
    callback_count: AtomicU64,
    error_count: AtomicU64,
    callback_frames: AtomicU32,
    latency_frames: AtomicU32,
}

impl Counters {
    fn problem(&self) -> Option<OutputProblem> {
        match self.problem.load(Relaxed) {
            1 => Some(OutputProblem::DeviceUnavailable),
            2 => Some(OutputProblem::DeviceChanged),
            3 => Some(OutputProblem::StreamInvalidated),
            4 => Some(OutputProblem::Backend),
            5 => Some(OutputProblem::PermissionDenied),
            6 => Some(OutputProblem::ReconnectFailed),
            _ => None,
        }
    }

    fn invalidate(&self, problem: OutputProblem) {
        if self
            .problem
            .compare_exchange(0, problem as u8, Relaxed, Relaxed)
            .is_ok()
        {
            self.error_count.fetch_add(1, Relaxed);
        }
    }

    fn record_callback(&self, frames: u32) {
        self.callback_frames.store(frames, Relaxed);
        self.callback_count.fetch_add(1, Relaxed);
    }
}

pub struct Output {
    // The native stream owns the callback and must dispose it before Control.
    stream: Option<audio::Stream>,
    control: Control,
    monitor: MonitorControl,
    config: OutputConfig,
    counters: Arc<Counters>,
}

impl Output {
    pub fn open_default(doc: &ProjectDocument, stamp: GraphStamp) -> Result<Self, IoError> {
        Self::open(doc, stamp, &OutputSettings::default())
    }

    pub fn open(
        doc: &ProjectDocument,
        stamp: GraphStamp,
        settings: &OutputSettings,
    ) -> Result<Self, IoError> {
        let (device, config, renderer) = prepare(doc, settings)?;
        Self::start(device, config, renderer, stamp)
    }

    /// Rebuilds a stopped graph with the chosen settings. Returns the new stream configuration.
    /// Preflight failures preserve the old stream. A start failure leaves output disconnected.
    pub fn reconnect(
        &mut self,
        doc: &ProjectDocument,
        stamp: GraphStamp,
        settings: &OutputSettings,
    ) -> Result<OutputConfig, IoError> {
        let (device, config, renderer) = prepare(doc, settings)?;
        self.control.stop();
        drop(self.stream.take());
        match Self::start(device, config, renderer, stamp) {
            Ok(replacement) => {
                *self = replacement;
                Ok(self.config.clone())
            }
            Err(error) => {
                self.counters.invalidate(OutputProblem::ReconnectFailed);
                Err(error)
            }
        }
    }

    fn start(
        device: audio::Device,
        config: OutputConfig,
        renderer: Renderer,
        stamp: GraphStamp,
    ) -> Result<Self, IoError> {
        let (control, endpoint) = ndms_realtime::connect(renderer, stamp);
        let counters = Arc::new(Counters::default());
        let (monitor, monitor_endpoint) = monitor::connect();
        let (stream, config) =
            device.start(config, endpoint, Arc::clone(&counters), monitor_endpoint)?;
        Ok(Self {
            stream: Some(stream),
            control,
            monitor,
            config,
            counters,
        })
    }

    /// Attach a monitor only after explicit user opt-in. Detaching takes effect at the next callback.
    pub fn set_monitor(&mut self, monitor: Option<OutputMonitor>) -> Result<(), IoError> {
        if self.stream.is_none() {
            return Err(IoError::AudioDeviceUnavailable(
                self.config.device_id.clone(),
            ));
        }
        self.monitor.set(monitor)
    }

    pub fn control(&mut self) -> &mut Control {
        &mut self.control
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    pub fn error_count(&self) -> u64 {
        self.status().error_count
    }

    pub fn status(&self) -> OutputStatus {
        if self.counters.problem().is_none()
            && let Some(problem) = self.stream.as_ref().and_then(audio::Stream::problem)
        {
            self.counters.invalidate(problem);
        }
        let problem = self.counters.problem();
        let callback_frames = self.counters.callback_frames.load(Relaxed);
        let latency_frames = self.counters.latency_frames.load(Relaxed);
        OutputStatus {
            needs_reconnect: problem.is_some(),
            problem,
            callback_count: self.counters.callback_count.load(Relaxed),
            error_count: self.counters.error_count.load(Relaxed),
            callback_frames: (callback_frames != 0).then_some(callback_frames),
            latency_frames: (latency_frames != 0)
                .then_some(latency_frames)
                .or(self.config.latency_frames),
        }
    }
}

fn prepare(
    doc: &ProjectDocument,
    settings: &OutputSettings,
) -> Result<(audio::Device, OutputConfig, Renderer), IoError> {
    settings.validate()?;
    let (device, config) = audio::Device::prepare(settings)?;
    let renderer = Renderer::prepare(doc, config.sample_rate)?;
    Ok((device, config, renderer))
}

fn verify_setting(
    setting: &'static str,
    requested: Option<u32>,
    actual: Option<u32>,
) -> Result<(), IoError> {
    if let Some(requested) = requested {
        let actual = actual.ok_or(IoError::UnknownSetting(setting))?;
        if requested != actual {
            return Err(IoError::SettingMismatch {
                setting,
                requested,
                actual,
            });
        }
    }
    Ok(())
}

fn normalized(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn write_output<T: Copy>(
    endpoint: &mut AudioEndpoint,
    output: &mut [T],
    config: &OutputConfig,
    counters: &Counters,
    monitor: &mut MonitorEndpoint,
    convert: impl Fn(f32) -> T,
) {
    let channels = usize::from(config.channels);
    let silence = convert(0.0);
    counters.record_callback((output.len() / channels) as u32);
    if counters.problem.load(Relaxed) != 0 {
        output.fill(silence);
        return;
    }
    monitor.refresh();
    if let Some(active) = &mut monitor.active {
        endpoint.process_interleaved_with_monitor(
            output,
            channels,
            |sample| convert(normalized(sample)),
            |_, _, _, frames| {
                active.sink.mix(active.generation, frames, active.gain);
            },
        );
    } else {
        endpoint.process_interleaved_with(output, channels, |sample| convert(normalized(sample)));
    }
    if config.pair != ChannelPair::default() {
        route_pair(output, channels, config.pair, silence);
    }
}

fn route_pair<T: Copy>(output: &mut [T], channels: usize, pair: ChannelPair, silence: T) {
    for frame in output.chunks_exact_mut(channels) {
        let (left, right) = (frame[0], frame[1]);
        frame[0] = silence;
        frame[1] = silence;
        frame[usize::from(pair.left)] = left;
        frame[usize::from(pair.right)] = right;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_pair_only_and_preserves_mapping_order() {
        let mut data = [0.25, -0.5, 0.0, 0.0, -0.75, 1.0, 0.0, 0.0];
        route_pair(&mut data, 4, ChannelPair { left: 3, right: 2 }, 0.0);
        assert_eq!(data, [0.0, 0.0, -0.5, 0.25, 0.0, 0.0, 1.0, -0.75]);

        let mut unsigned = [400, 300, 32768, 32768];
        route_pair(&mut unsigned, 4, ChannelPair { left: 0, right: 3 }, 32768);
        assert_eq!(unsigned, [400, 32768, 32768, 300]);
    }

    #[test]
    fn output_sanitizes_samples() {
        assert_eq!(normalized(f32::NAN), 0.0);
        assert_eq!(normalized(f32::INFINITY), 0.0);
        assert_eq!(normalized(-2.0), -1.0);
        assert_eq!(normalized(2.0), 1.0);
        assert_eq!(normalized(0.125), 0.125);
    }

    #[test]
    fn invalid_settings_are_explicit() {
        let settings = OutputSettings {
            sample_rate: Some(0),
            ..Default::default()
        };
        assert!(matches!(
            settings.validate(),
            Err(IoError::ZeroSetting { .. })
        ));
        assert!(matches!(
            ChannelPair { left: 0, right: 0 }.validate(2),
            Err(IoError::DuplicateChannels)
        ));
        assert!(matches!(
            ChannelPair { left: 2, right: 3 }.validate(2),
            Err(IoError::ChannelOutOfRange { .. })
        ));
        assert!(matches!(
            verify_setting("sample rate", Some(44_100), Some(48_000)),
            Err(IoError::SettingMismatch { .. })
        ));
        assert!(matches!(
            verify_setting("buffer frames", Some(128), None),
            Err(IoError::UnknownSetting("buffer frames"))
        ));
    }
}
