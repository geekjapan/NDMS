// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(all(windows, target_pointer_width = "64"))]
pub mod asio;
pub mod asio_format;
#[cfg(any(test, all(windows, target_pointer_width = "64")))]
mod asio_output;
#[cfg(all(test, not(all(windows, target_pointer_width = "64"))))]
#[path = "asio/driver/session.rs"]
mod asio_session;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod audio_with_silent;
mod audition;
#[cfg(target_os = "macos")]
mod core_audio;
#[cfg(not(target_os = "macos"))]
mod cpal_audio;
#[cfg(any(test, not(target_os = "macos")))]
mod cpal_startup;
pub mod gamepad;
#[cfg(any(target_os = "macos", test))]
mod hardware_buffer;
mod input;
mod midi;
mod monitor;
#[cfg(any(test, not(target_os = "macos")))]
mod output_channels;
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
mod silent;
#[cfg(all(windows, target_pointer_width = "64"))]
mod wasapi;
#[cfg(any(test, all(windows, target_pointer_width = "64")))]
mod wasapi_format;
#[cfg(any(target_os = "macos", test))]
mod workgroup;
pub use audition::{PreviewStream, SamplePreview};
pub use input::{
    Input, InputBlocks, InputChannels, InputClock, InputConfig, InputDevice, InputMonitor,
    InputProblem, InputRoute, InputStatus, RecordingClock,
};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub use input::{InputPort, InputWriter, input_port};
pub use monitor::OutputMonitor;
use monitor::{MonitorControl, MonitorEndpoint};
#[doc(hidden)]
pub use silent::StepClock;
#[cfg(target_os = "macos")]
pub use workgroup::AudioWorkgroupObserver;

#[cfg(all(windows, target_pointer_width = "64"))]
use asio as audio;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use audio_with_silent as audio;
#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
)))]
use cpal_audio as audio;
pub use midi::*;

use ndms_engine::{RenderError, Renderer, StereoMaster};
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed},
};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Optional auxiliary output mix. The callback runs on the audio thread and must be realtime-safe.
pub type OutputMix = Box<dyn FnMut(&mut [[f32; 2]]) + Send>;

#[derive(Debug, Error)]
pub enum IoError {
    #[cfg(all(windows, target_pointer_width = "64"))]
    #[error(
        "WASAPI exclusive output timed out and is still releasing the device. Retry after it stops."
    )]
    WasapiCleanupPending,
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
    #[error("no default audio input device")]
    NoDefaultInput,
    #[error("audio device {0} is unavailable")]
    AudioDeviceUnavailable(String),
    #[error("invalid audio device ID {0:?}")]
    InvalidAudioDeviceId(String),
    #[error("left and right require different channels")]
    DuplicateChannels,
    #[error("Main and Cue require separate output channels")]
    OverlappingCue,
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
    #[error(
        "renderer was prepared at {renderer_rate} Hz; the selected output uses {output_rate} Hz"
    )]
    RendererRateMismatch {
        renderer_rate: f64,
        output_rate: u32,
    },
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

impl IoError {
    /// The output failed or is too narrow, so another device or the silent clock can take over.
    /// Invalid settings and unusable projects would fail there too.
    pub fn is_output_failure(&self) -> bool {
        #[cfg(all(windows, target_pointer_width = "64"))]
        if matches!(self, Self::WasapiCleanupPending) {
            return true;
        }
        matches!(
            self,
            Self::NoDefaultOutput
                | Self::ChannelOutOfRange { .. }
                | Self::AudioDeviceUnavailable(_)
                | Self::InvalidAudioDeviceId(_)
                | Self::SettingMismatch { .. }
                | Self::UnknownSetting(_)
                | Self::UnsupportedOutputConfig
                | Self::AudioBackend { .. }
        )
    }
}

fn backend_error(operation: &'static str, error: impl std::fmt::Display) -> IoError {
    IoError::AudioBackend {
        operation,
        detail: error.to_string(),
    }
}

/// Zero-based physical channels. The same index on both sides selects one mono output.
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
    pub fn mono(channel: u16) -> Self {
        Self {
            left: channel,
            right: channel,
        }
    }

    pub fn is_mono(self) -> bool {
        self.left == self.right
    }

    pub fn overlaps(self, other: Self) -> bool {
        [self.left, self.right]
            .iter()
            .any(|&ch| ch == other.left || ch == other.right)
    }

    /// Keep a surviving side of a saved output as mono when the device shrinks.
    pub fn available(self, channels: u16) -> Option<Self> {
        match (self.left < channels, self.right < channels) {
            (true, true) => Some(self),
            (true, false) => Some(Self::mono(self.left)),
            (false, true) => Some(Self::mono(self.right)),
            (false, false) => None,
        }
    }

    /// A 1/2, 3/4, … pair can lose its second channel. Other pairs stay as they are.
    pub fn at_width(self, channels: u16) -> Self {
        if self.left.is_multiple_of(2) && self.right == self.left + 1 {
            self.available(channels).unwrap_or(self)
        } else {
            self
        }
    }

    /// Whether the assigned output channels can carry PCM on this device.
    pub fn supported_by(self, outputs: &[bool]) -> bool {
        [self.left, self.right]
            .into_iter()
            .all(|index| outputs.get(usize::from(index)) == Some(&true))
    }

    fn validate(self, channels: u16) -> Result<(), IoError> {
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
    pub cue_pair: Option<ChannelPair>,
}

impl OutputSettings {
    /// What playback asks for after these settings failed. As in Nota, a missing device becomes
    /// the system default (CoreAudioDriver_mac.mm:528, MiniaudioDriver.cpp:78) and any other
    /// failure the system default in its own format (MiniaudioDriver.cpp:114). Nota resamples
    /// for a device without the chosen rate, so such a device stays and runs at its own rate.
    /// None means that only a silent output is left.
    pub fn after_failure(&self, error: &IoError) -> Option<Self> {
        if !error.is_output_failure() {
            return None;
        }
        if self.device_id.is_some()
            && self.sample_rate.is_some()
            && matches!(error, IoError::UnsupportedOutputConfig)
        {
            return Some(Self {
                sample_rate: None,
                ..self.clone()
            });
        }
        let missing = self.device_id.is_some()
            && matches!(
                error,
                IoError::AudioDeviceUnavailable(_) | IoError::InvalidAudioDeviceId(_)
            );
        let mut next = Self {
            device_id: None,
            sample_rate: self.sample_rate.filter(|_| missing),
            buffer_frames: self.buffer_frames.filter(|_| missing),
            ..self.clone()
        };
        // The channels were chosen for the device that failed.
        if self.device_id.is_some() || matches!(error, IoError::ChannelOutOfRange { .. }) {
            next.pair = ChannelPair::default();
            next.cue_pair = None;
        }
        (next != *self).then_some(next)
    }

    pub fn validate_channels(&self, channels: u16) -> Result<(), IoError> {
        self.stream_pairs(channels).map(drop)
    }

    /// The pairs this device plays. Saved pairs keep their width for a wider device.
    fn stream_pairs(&self, channels: u16) -> Result<(ChannelPair, Option<ChannelPair>), IoError> {
        let main = self.pair.at_width(channels);
        let cue = self.cue_pair.map(|pair| pair.at_width(channels));
        main.validate(channels)?;
        if let Some(cue) = cue {
            cue.validate(channels)?;
            if main.overlaps(cue) {
                return Err(IoError::OverlappingCue);
            }
        }
        Ok((main, cue))
    }

    fn validate(&self) -> Result<(), IoError> {
        self.validate_channels(u16::MAX)?;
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

/// Negotiate the saved settings, then those that each failure falls back to.
fn try_fallbacks(
    settings: &OutputSettings,
    mut negotiate: impl FnMut(&OutputSettings) -> Result<OutputNegotiation, IoError>,
) -> Result<OutputNegotiation, IoError> {
    let mut attempt = settings.clone();
    loop {
        match negotiate(&attempt) {
            Ok(negotiation) => return Ok(negotiation),
            Err(error) => attempt = attempt.after_failure(&error).ok_or(error)?,
        }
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

/// An installed ASIO driver. Listing reads its registration without loading it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsioDriver {
    /// Class ID that loads the driver.
    pub id: String,
    /// Registration name. It outlives an update that changes the class ID.
    pub key: String,
    /// Display name, unique within one listing.
    pub name: String,
}

impl AsioDriver {
    /// Find a saved driver by class ID, then by registration name.
    pub fn find<'a>(installed: &'a [Self], id: &str, key: &str) -> Option<&'a Self> {
        installed
            .iter()
            .find(|driver| !id.is_empty() && driver.id.eq_ignore_ascii_case(id))
            .or_else(|| {
                installed
                    .iter()
                    .find(|driver| !key.is_empty() && driver.key == key)
            })
    }
}

#[cfg(test)]
#[test]
fn f0035_saved_asio_driver_is_found_by_class_id_before_registration_name() {
    let driver = |id: &str, key: &str| AsioDriver {
        id: id.into(),
        key: key.into(),
        name: format!("{key} display"),
    };
    let installed = [driver("{AAAA}", "Alpha"), driver("{BBBB}", "Beta")];
    let find = |id, key| AsioDriver::find(&installed, id, key).map(|found| found.id.as_str());
    assert_eq!(find("{bbbb}", "Alpha"), Some("{BBBB}"));
    assert_eq!(find("{0000}", "Alpha"), Some("{AAAA}"));
    assert_eq!(find("{0000}", "Alpha display"), None);
    assert_eq!(find("{0000}", ""), None);
    assert_eq!(find("", ""), None);
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceInventory {
    pub audio: Vec<AudioDeviceInfo>,
    pub midi: MidiInventory,
}

/// Read audio device metadata without opening a stream or enumerating MIDI ports.
pub fn enumerate_audio() -> Result<Vec<AudioDeviceInfo>, IoError> {
    audio::enumerate()
}

pub fn enumerate() -> Result<DeviceInventory, IoError> {
    Ok(DeviceInventory {
        audio: enumerate_audio()?,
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
    pub cue_pair: Option<ChannelPair>,
    /// Configured native buffer size. A negotiation may report the requested size pending open.
    pub buffer_frames: Option<u32>,
    /// Backend estimate in frames. Loopback latency can differ.
    pub latency_frames: Option<u32>,
    pub sample_format: String,
}

const SILENT_OUTPUT_ID: &str = "ndms:silent";

impl OutputConfig {
    /// Whether the graph is driven by the software clock instead of a native output.
    pub fn is_silent(&self) -> bool {
        self.device_id == SILENT_OUTPUT_ID
    }

    /// How much later External MIDI is sent so it sounds together with this output. Only an ASIO
    /// driver's own figure counts, as in Nota (IAudioOutputStream.h 33, AsioDriver_win.cpp 146).
    pub fn midi_latency(&self) -> Duration {
        let frames = self
            .latency_frames
            .filter(|_| self.device_id.starts_with("asio:"));
        Duration::from_secs_f64(f64::from(frames.unwrap_or(0)) / f64::from(self.sample_rate.max(1)))
    }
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
    output_pairs: AtomicU64,
    problem: AtomicU8,
    callback_count: AtomicU64,
    error_count: AtomicU64,
    callback_frames: AtomicU32,
    latency_frames: AtomicU32,
    callback_host_time: AtomicU64,
    xruns: AtomicU64,
    cpu_load: AtomicU32,
    callback_cpu_ns: AtomicU64,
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

    fn set_output_pairs(&self, main: ChannelPair, cue: Option<ChannelPair>) {
        let [cue_left, cue_right] = cue.map_or([u16::MAX; 2], |cue| [cue.left, cue.right]);
        let [left, right, cue_left, cue_right] =
            [main.left, main.right, cue_left, cue_right].map(u64::from);
        self.output_pairs.store(
            left | (right << 16) | (cue_left << 32) | (cue_right << 48),
            Relaxed,
        );
    }

    fn output_pairs(&self, config: &OutputConfig) -> (ChannelPair, Option<ChannelPair>) {
        let value = self.output_pairs.load(Relaxed);
        if value == 0 {
            return (config.pair, config.cue_pair);
        }
        let pair = |offset| ChannelPair {
            left: (value >> offset) as u16,
            right: (value >> (offset + 16)) as u16,
        };
        let cue = pair(32);
        (pair(0), (cue.left != u16::MAX).then_some(cue))
    }

    fn notify_xrun(&self) {
        self.xruns.fetch_add(1, Relaxed);
    }

    fn record_load(&self, value: f32) {
        let old = f32::from_bits(self.cpu_load.load(Relaxed));
        let load = 0.9 * old + 0.1 * value.clamp(0.0, 1.0);
        self.cpu_load.store(load.to_bits(), Relaxed);
    }

    fn record_callback(&self, frames: u32) {
        self.callback_frames.store(frames, Relaxed);
        self.callback_count.fetch_add(1, Relaxed);
    }

    fn record_callback_cpu(&self, elapsed_ns: u64) {
        let _ = self
            .callback_cpu_ns
            .fetch_update(Relaxed, Relaxed, |total| {
                Some(total.max(1).saturating_add(elapsed_ns))
            });
    }

    fn audio_thread_cpu_seconds(&self) -> Option<f64> {
        self.callback_cpu_ns
            .load(Relaxed)
            .checked_sub(1)
            .map(|ns| ns as f64 * 1e-9)
    }
}

pub struct Output {
    #[cfg(target_os = "macos")]
    workgroup_host: workgroup::HostLink,
    // The native stream owns the callback and must dispose it before Control.
    stream: Option<audio::Stream>,
    control: Control,
    monitor: MonitorControl,
    audition: audition::Control,
    config: OutputConfig,
    counters: Arc<Counters>,
}

/// A selected output configuration. Exclusive drivers can reserve the device here.
/// Playback begins only when the negotiation is consumed.
pub struct OutputNegotiation {
    device: audio::Device,
    config: OutputConfig,
}

impl OutputNegotiation {
    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn open_prepared(self, renderer: Renderer, stamp: GraphStamp) -> Result<Output, IoError> {
        self.open_prepared_with_mix(renderer, stamp, None)
    }

    pub fn open_prepared_with_mix(
        self,
        renderer: Renderer,
        stamp: GraphStamp,
        mix: Option<OutputMix>,
    ) -> Result<Output, IoError> {
        self.validate_prepared(&renderer)?;
        self.start(renderer, stamp, mix, None)
    }

    pub fn open_prepared_with_stereo(
        self,
        renderer: Renderer,
        stamp: GraphStamp,
        stereo: StereoMaster,
    ) -> Result<Output, IoError> {
        self.validate_prepared(&renderer)?;
        self.start(renderer, stamp, None, Some(stereo))
    }

    /// Whether `renderer` can still start on this device.
    pub fn validate_prepared(&self, renderer: &Renderer) -> Result<(), IoError> {
        verify_renderer_rate(self.config.sample_rate, renderer.sample_rate())?;
        #[cfg(target_os = "macos")]
        self.device.validate_prepared(&self.config)?;
        Ok(())
    }

    fn start(
        self,
        renderer: Renderer,
        stamp: GraphStamp,
        mix: Option<OutputMix>,
        stereo: Option<StereoMaster>,
    ) -> Result<Output, IoError> {
        let (control, endpoint) = ndms_realtime::connect(renderer, stamp);
        let mut counters = Arc::new(Counters::default());
        let (monitor, audition, mut monitor_endpoint) = monitor::connect();
        monitor_endpoint.mix = mix;
        monitor_endpoint.stereo = stereo;
        let (stream, config) =
            self.device
                .start(self.config, endpoint, &mut counters, monitor_endpoint)?;
        Ok(Output {
            #[cfg(target_os = "macos")]
            workgroup_host: Default::default(),
            stream: Some(stream),
            control,
            monitor,
            audition,
            config,
            counters,
        })
    }
}

#[cfg(target_os = "macos")]
fn workgroup_uid<'a>(stream: Option<&audio::Stream>, config: &'a OutputConfig) -> Option<&'a str> {
    match stream {
        Some(audio::Stream::Native(stream)) if stream.supports_au_workgroup() => {
            config.device_id.strip_prefix("coreaudio:")
        }
        _ => None,
    }
}

impl Output {
    /// Notify the AU host on registration and across reconnects. A live binding
    /// receives None before the output stops or the observer is replaced.
    #[cfg(target_os = "macos")]
    pub fn set_audio_workgroup_observer(&mut self, observer: Option<AudioWorkgroupObserver>) {
        self.workgroup_host
            .set(observer, workgroup_uid(self.stream.as_ref(), &self.config));
    }

    /// Inspect the chosen output's settings without opening a stream or changing the device.
    pub fn negotiate(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
        settings.validate()?;
        #[cfg(all(windows, target_pointer_width = "64"))]
        wasapi::check_released(settings.device_id.as_deref())?;
        let (device, config) = audio::Device::prepare(settings)?;
        Ok(OutputNegotiation { device, config })
    }

    /// Negotiate a saved output for playback. On macOS, the start also sets the saved buffer and
    /// accepts the size that the device keeps.
    pub fn negotiate_saved(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
        #[cfg(target_os = "macos")]
        {
            settings.validate()?;
            let (device, config) =
                audio::Device::prepare_buffer(settings, hardware_buffer::Intent::Prefer)?;
            Ok(OutputNegotiation { device, config })
        }
        #[cfg(not(target_os = "macos"))]
        Self::negotiate(settings)
    }

    /// Negotiate the saved output, then the system default. Linux ends with a silent clock.
    pub fn negotiate_playback(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
        #[cfg(target_os = "linux")]
        return audio::playback(settings, Self::negotiate_saved);
        #[cfg(not(target_os = "linux"))]
        try_fallbacks(settings, Self::negotiate_saved)
    }

    /// Prepare an explicit buffer change without writing device properties until stream start.
    pub fn negotiate_buffer_change(
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        #[cfg(target_os = "macos")]
        {
            settings.validate()?;
            let (device, config) =
                audio::Device::prepare_buffer(settings, hardware_buffer::Intent::Change)?;
            Ok(OutputNegotiation { device, config })
        }
        #[cfg(not(target_os = "macos"))]
        Self::negotiate(settings)
    }

    pub fn open_default(doc: &ProjectDocument, stamp: GraphStamp) -> Result<Self, IoError> {
        Self::open(doc, stamp, &OutputSettings::default())
    }

    pub fn open(
        doc: &ProjectDocument,
        stamp: GraphStamp,
        settings: &OutputSettings,
    ) -> Result<Self, IoError> {
        let negotiation = Self::negotiate(settings)?;
        let renderer = Renderer::prepare(doc, negotiation.config.sample_rate)?;
        negotiation.open_prepared(renderer, stamp)
    }

    /// Rebuilds a stopped graph with the chosen settings. Returns the new stream configuration.
    /// Preflight failures preserve the old stream. A start failure leaves output disconnected.
    pub fn reconnect(
        &mut self,
        doc: &ProjectDocument,
        stamp: GraphStamp,
        settings: &OutputSettings,
    ) -> Result<OutputConfig, IoError> {
        let negotiation = Self::negotiate(settings)?;
        let renderer = Renderer::prepare(doc, negotiation.config.sample_rate)?;
        self.reconnect_prepared(negotiation, renderer, stamp)
    }

    /// Validate the prepared renderer before replacing the current stream.
    /// Native start failures leave output disconnected.
    pub fn reconnect_prepared(
        &mut self,
        negotiation: OutputNegotiation,
        renderer: Renderer,
        stamp: GraphStamp,
    ) -> Result<OutputConfig, IoError> {
        self.reconnect_prepared_with_stereo(negotiation, renderer, stamp, None)
    }

    pub fn reconnect_prepared_with_stereo(
        &mut self,
        negotiation: OutputNegotiation,
        renderer: Renderer,
        stamp: GraphStamp,
        stereo: Option<StereoMaster>,
    ) -> Result<OutputConfig, IoError> {
        negotiation.validate_prepared(&renderer)?;
        self.control.stop();
        self.close();
        match negotiation.start(renderer, stamp, None, stereo) {
            Ok(replacement) => {
                #[cfg(target_os = "macos")]
                let replacement = {
                    let mut next = replacement;
                    next.workgroup_host = std::mem::take(&mut self.workgroup_host);
                    next.workgroup_host
                        .reconnect(workgroup_uid(next.stream.as_ref(), &next.config));
                    next
                };
                *self = replacement;
                Ok(self.config.clone())
            }
            Err(error) => {
                self.counters.invalidate(OutputProblem::ReconnectFailed);
                Err(error)
            }
        }
    }

    /// Close the device. Returns the graph that it was playing, at the last sample it played.
    pub fn close(&mut self) -> Option<(GraphStamp, Renderer)> {
        #[cfg(target_os = "macos")]
        self.workgroup_host.detach();
        drop(self.stream.take());
        self.control.take_closed_graph()
    }

    /// A reopened device needs fresh permission, even when its name and sample rate match.
    pub fn monitor_connection(&self) -> u64 {
        self.monitor.connection
    }

    /// The control thread may defer rapid route edits until the next audio block.
    pub fn monitor_ready(&self) -> bool {
        self.monitor.ready()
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

    /// Replace the entire set of authorized inputs on one callback boundary.
    pub fn set_monitors(&mut self, monitors: Vec<OutputMonitor>) -> Result<(), IoError> {
        if self.stream.is_none() {
            return Err(IoError::AudioDeviceUnavailable(
                self.config.device_id.clone(),
            ));
        }
        self.monitor.replace(monitors)
    }

    /// Mix owner-approved stereo frames through this already-open output, starting at frame zero.
    pub fn play_sample_preview(&mut self, samples: audition::Frames, sample_rate: u32) -> bool {
        !self.status().needs_reconnect
            && self.is_available()
            && self.audition.play(samples, sample_rate)
    }

    /// Start a sample player on this already-open output without changing the song transport.
    pub fn start_sample_preview(
        &mut self,
        samples: audition::Frames,
        rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Option<SamplePreview> {
        if self.status().needs_reconnect || !self.is_available() || self.config.is_silent() {
            return None;
        }
        self.audition
            .start_player(samples, rate, start, repeat, gain)
    }

    /// Start bounded file playback on the same channel pair as in-memory previews.
    pub fn start_stream_preview(
        &mut self,
        stream: PreviewStream,
        rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Option<SamplePreview> {
        if self.status().needs_reconnect || !self.is_available() || self.config.is_silent() {
            return None;
        }
        self.audition
            .start_stream(stream, rate, start, repeat, gain)
    }

    /// Stop a preview started by play_sample_preview without changing the transport or monitor.
    pub fn stop_sample_preview(&mut self) {
        self.audition.stop();
    }

    /// Anchor input to the callback that renders the first count-in sample.
    pub fn clocked_count_in_mixer(
        &self,
        clock: RecordingClock,
        mut mixer: Box<ndms_realtime::CountInMixer>,
    ) -> Box<ndms_realtime::CountInMixer> {
        let counters = Arc::clone(&self.counters);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let _ = midi_host_time();
        let mut started = false;
        Box::new(move |main, cue| {
            if !started {
                let host = counters.callback_host_time.load(Relaxed);
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                let host = if host == 0 { midi_host_time() } else { host };
                clock.start(host);
                started = true;
            }
            mixer(main, cue);
        })
    }

    /// Share the first rolling output sample's host time and Arrangement frame with input.
    pub fn arm_rolling_capture(
        &mut self,
        stamp: GraphStamp,
        bus: Option<(ndms_engine::NodeId, usize)>,
        clock: RecordingClock,
        retake_frame: Option<u64>,
    ) -> Result<Option<ndms_realtime::BusCapture>, ndms_realtime::BusCaptureStartError> {
        self.arm_rolling_take(stamp, bus, clock, retake_frame, false)
            .map(|take| take.bus)
    }

    /// Start the slot snapshot at the same sample as the timestamped device inputs.
    pub fn arm_rolling_take(
        &mut self,
        stamp: GraphStamp,
        bus: Option<(ndms_engine::NodeId, usize)>,
        clock: RecordingClock,
        retake_frame: Option<u64>,
        follow_session: bool,
    ) -> Result<ndms_realtime::RollingCapture, ndms_realtime::BusCaptureStartError> {
        let counters = Arc::clone(&self.counters);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        let _ = midi_host_time();
        self.control.arm_rolling_take(
            stamp,
            bus,
            retake_frame,
            Box::new(move |frame| {
                let Some(frame) = frame else {
                    clock.cancel_rolling();
                    return false;
                };
                let host = counters.callback_host_time.load(Relaxed);
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                let host = if host == 0 { midi_host_time() } else { host };
                clock.start_rolling(host.max(1), frame)
            }),
            follow_session,
        )
    }

    pub fn count_in_remaining(&self) -> u64 {
        self.control.count_in_remaining()
    }

    pub fn control(&mut self) -> &mut Control {
        self.audition.reclaim();
        &mut self.control
    }

    /// Change the physical Main and Cue channels at the next callback without reopening.
    /// False means that the open stream cannot carry the requested routes.
    pub fn set_output_pairs(&mut self, main: ChannelPair, cue: Option<ChannelPair>) -> bool {
        if !self.is_available() || self.config.is_silent() {
            return false;
        }
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(asio) = self.asio() {
            let supported = &asio.config().supported_outputs;
            if self.status().needs_reconnect
                || !main.supported_by(supported)
                || cue.is_some_and(|cue| !cue.supported_by(supported))
            {
                return false;
            }
        }
        let requested = OutputSettings {
            pair: main,
            cue_pair: cue,
            ..Default::default()
        };
        let Ok((main, cue)) = requested.stream_pairs(self.config.channels) else {
            return false;
        };
        self.counters.set_output_pairs(main, cue);
        self.config.pair = main;
        self.config.cue_pair = cue;
        true
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Whether the live native ASIO driver changed its sample rate during this stream.
    pub fn driver_sample_rate_changed(&self) -> bool {
        #[cfg(all(windows, target_pointer_width = "64"))]
        return self
            .asio()
            .is_some_and(asio::Active::driver_sample_rate_changed);
        #[cfg(not(all(windows, target_pointer_width = "64")))]
        false
    }

    pub fn error_count(&self) -> u64 {
        self.status().error_count
    }

    /// A started stream whose backend has not reported invalidation.
    pub fn is_available(&self) -> bool {
        #[cfg(all(windows, target_pointer_width = "64"))]
        let problem = match &self.stream {
            Some(audio::Stream::WasapiExclusive(stream)) => stream.problem(),
            Some(audio::Stream::System(stream)) => stream.problem(),
            _ => None,
        };
        #[cfg(not(any(target_os = "macos", all(windows, target_pointer_width = "64"))))]
        let problem = self.stream.as_ref().and_then(audio::Stream::problem);
        #[cfg(not(target_os = "macos"))]
        if let Some(problem) = problem {
            self.counters.invalidate(problem);
        }
        self.stream.is_some() && self.counters.problem().is_none()
    }

    pub fn snapshot(&self) -> ndms_realtime::Snapshot {
        self.control.snapshot()
    }

    pub fn xrun_count(&self) -> u64 {
        let count = self.counters.xruns.load(Relaxed);
        #[cfg(all(windows, target_pointer_width = "64"))]
        if let Some(asio) = self.asio() {
            return count.saturating_add(asio.xrun_count());
        }
        count
    }

    pub fn cpu_load(&self) -> f32 {
        f32::from_bits(self.counters.cpu_load.load(Relaxed))
    }

    /// Cumulative CPU time actually spent in this stream's output callbacks.
    pub fn audio_thread_cpu_seconds(&self) -> Option<f64> {
        self.counters.audio_thread_cpu_seconds()
    }

    /// Inject one synthetic dropout notification into the reported count.
    pub fn xrun_selftest(&self) -> bool {
        let before = self.xrun_count();
        self.counters.notify_xrun();
        self.xrun_count() > before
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

/// Exercise the native notification counter without opening an audio device.
pub fn xrun_counter_selftest() -> bool {
    let counters = Counters::default();
    counters.notify_xrun();
    counters.xruns.load(Relaxed) == 1
}

fn verify_renderer_rate(output_rate: u32, renderer_rate: f64) -> Result<(), IoError> {
    if renderer_rate != f64::from(output_rate) {
        return Err(IoError::RendererRateMismatch {
            renderer_rate,
            output_rate,
        });
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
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

use ndms_engine::thread_cpu_nanos;

fn write_output<T: Copy>(
    endpoint: &mut AudioEndpoint,
    output: &mut [T],
    config: &OutputConfig,
    counters: &Counters,
    monitor: &mut MonitorEndpoint,
    convert: impl Fn(f32) -> T,
) {
    let (main, cue) = counters.output_pairs(config);
    let channels = usize::from(config.channels);
    counters.record_callback((output.len() / channels) as u32);
    if counters.problem.load(Relaxed) != 0 {
        output.fill(convert(0.0));
        return;
    }
    let started = Instant::now();
    let cpu_start = thread_cpu_nanos();
    let indices = |pair: ChannelPair| [pair.left, pair.right].map(usize::from);
    let routes = ndms_realtime::DeviceOutputs {
        main: indices(main),
        cue: cue.map(indices),
    };
    let callback = endpoint.begin_routed_device_callback(output, channels, routes);
    render_output(callback, monitor, config, cue.is_some(), convert);
    if let Some(start) = cpu_start
        && let Some(elapsed) = thread_cpu_nanos().and_then(|end| end.checked_sub(start))
    {
        counters.record_callback_cpu(elapsed);
    }
    let frames = output.len() / channels;
    if frames > 0 {
        let ratio = started.elapsed().as_secs_f64() * f64::from(config.sample_rate) / frames as f64;
        counters.record_load(ratio as f32);
    }
}

fn render_output<T: Copy>(
    callback: ndms_realtime::DeviceCallback<'_, T>,
    monitor: &mut MonitorEndpoint,
    config: &OutputConfig,
    separate_cue: bool,
    convert: impl Fn(f32) -> T,
) {
    monitor.refresh();
    let audition = monitor.audition.refresh();
    let convert = |sample| convert(normalized(sample));
    let stereo = monitor.stereo.as_ref().filter(|stereo| stereo.is_enabled());
    if separate_cue
        || audition
        || monitor.active.is_some()
        || monitor.mix.is_some()
        || stereo.is_some()
    {
        let (tracks, mut main_input) = match monitor.active.as_mut() {
            Some(group) => (group.tracks.as_mut_slice(), group.main.as_mut()),
            None => (&mut [][..], None),
        };
        let mut live = false;
        for track in &mut *tracks {
            track.index = track
                .input
                .track
                .and_then(|route| callback.monitor_track(track.input.generation, route));
            live |= track.index.is_some();
            track.used = false;
        }
        tracks.sort_unstable_by_key(|track| track.index);
        let mut read = |index, _, frames: &mut [[f32; 2]]| {
            let Ok(slot) = tracks.binary_search_by_key(&Some(index), |track| track.index) else {
                return false;
            };
            let track = &mut tracks[slot];
            let input = &mut track.input;
            track.used = input.sink.mix_live(input.generation, frames, input.gain);
            track.used
        };
        let mut mix_main = |_, _, _, frames: &mut [[f32; 2]]| {
            if let Some(active) = main_input.as_mut() {
                active.sink.mix(active.generation, frames, active.gain);
            }
            if audition {
                monitor.audition.render(frames, config.sample_rate);
            }
            if let Some(mix) = &mut monitor.mix {
                mix(frames);
            }
            if let Some(stereo) = stereo {
                stereo.observe(frames, config.sample_rate);
            }
        };
        callback.render_with_sources(convert, Some(&mut mix_main), live.then_some(&mut read));
        for track in tracks {
            if !track.used {
                track.input.sink.discard();
            }
        }
    } else {
        callback.render(convert, None, None);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn callback_cpu_clock_is_monotonic_and_reports_real_work() {
    let counter = Counters::default();
    assert_eq!(counter.audio_thread_cpu_seconds(), None);
    let wall = Instant::now();
    let start = thread_cpu_nanos().unwrap();
    for _ in 0..32_768 {
        std::hint::black_box(thread_cpu_nanos().unwrap());
    }
    let elapsed = thread_cpu_nanos().unwrap() - start;
    assert!(elapsed > 0);
    assert!(elapsed <= wall.elapsed().as_nanos() as u64);
    counter.record_callback_cpu(elapsed);
    assert_eq!(
        counter.audio_thread_cpu_seconds(),
        Some(elapsed as f64 * 1e-9)
    );
    eprintln!("thread CPU clock read {:.0} ns", elapsed as f64 / 32_768.0);
}

#[cfg(test)]
mod cue_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every other stream reports 0 in Nota (IAudioOutputStream.h 33).
    #[test]
    fn f1302_only_an_asio_output_delays_external_midi() {
        let mut config = Output::negotiate_silent().config().clone();
        config.sample_rate = 48_000;
        config.latency_frames = Some(480);
        for (id, expected) in [("asio:Interface", 10), ("coreaudio:1", 0), ("", 0)] {
            config.device_id = id.into();
            assert_eq!(config.midi_latency(), Duration::from_millis(expected));
        }
        config.device_id = "asio:Interface".into();
        config.latency_frames = None;
        assert_eq!(config.midi_latency(), Duration::ZERO);
    }

    #[test]
    fn cue_pair_must_not_overlap_main() {
        let legacy: OutputSettings = serde_json::from_str("{}").unwrap();
        assert!(legacy.validate().is_ok());
        assert_eq!(legacy.cue_pair, None);
        let settings = OutputSettings {
            cue_pair: Some(ChannelPair { left: 3, right: 2 }),
            ..legacy
        };
        assert!(settings.validate_channels(4).is_ok());
        assert!(settings.validate_channels(3).is_err());
        assert_eq!(
            serde_json::from_str::<OutputSettings>(&serde_json::to_string(&settings).unwrap())
                .unwrap(),
            settings
        );
        for (left, right) in [(0, 2), (3, 1), (1, 1), (3, 4)] {
            let output: OutputSettings = serde_json::from_value(serde_json::json!({
                "cue_pair": {"left": left, "right": right}
            }))
            .unwrap();
            assert!(output.validate_channels(4).is_err(), "{left}/{right}");
        }
    }

    #[test]
    fn cue_and_main_use_disjoint_channels_without_advancing_twice() {
        let doc = ProjectDocument::open(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reference/source.nota"),
        )
        .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["cue"] = serde_json::json!(true);
        manifest["tracks"][0]["volume"] = serde_json::json!(0);
        let doc = doc.with_manifest(manifest).unwrap();
        let renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let (_, _, mut monitor) = monitor::connect();
        monitor.mix = Some(Box::new(|frames| frames.fill([0.125, -0.375])));
        let counters = Counters::default();
        let config = OutputConfig {
            device_id: "test".into(),
            device_name: "test".into(),
            sample_rate: 48_000,
            channels: 6,
            pair: ChannelPair { left: 4, right: 1 },
            cue_pair: Some(ChannelPair { left: 3, right: 0 }),
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        control.play();
        let mut output = vec![f32::NAN; 6 * 641 + 2];
        write_output(
            &mut endpoint,
            &mut output,
            &config,
            &counters,
            &mut monitor,
            |v| v,
        );
        for (i, frame) in output.chunks_exact(6).enumerate() {
            let left = if i == 257 { 0.5 } else { 0.0 };
            let right = if i == 513 { -0.25 } else { 0.0 };
            assert_eq!(frame, [right, -0.375, 0.0, left, 0.125, 0.0], "frame {i}");
        }
        assert_eq!(&output[6 * 641..], &[0.0, 0.0]);
        assert_eq!(control.snapshot().position, 641);
        assert_eq!(control.snapshot().peak, [0.0; 2]);
    }

    #[test]
    fn f2062_saved_main_and_cue_survive_four_to_three_to_four_outputs() {
        let saved = ChannelPair { left: 2, right: 3 };
        for channels in [4, 3, 4] {
            let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
            let (mut control, mut endpoint) = ndms_realtime::connect(
                renderer,
                GraphStamp {
                    generation: 1,
                    revision: 0,
                },
            );
            let (_, _, mut monitor) = monitor::connect();
            let counters = Counters::default();
            let pair = saved.available(channels).unwrap();
            let config = OutputConfig {
                device_id: "test:ports".into(),
                device_name: "Synthetic".into(),
                sample_rate: 48_000,
                channels,
                pair,
                cue_pair: None,
                buffer_frames: Some(1),
                latency_frames: None,
                sample_format: "f32".into(),
            };
            control
                .play_after_count_in(
                    2,
                    Box::new(|main, cue| {
                        main.fill([0.75, -0.25]);
                        if let Some(cue) = cue {
                            cue.fill([0.125, -0.5]);
                        }
                    }),
                )
                .unwrap();
            let mut render = || {
                let mut frame = vec![f32::NAN; usize::from(channels)];
                write_output(
                    &mut endpoint,
                    &mut frame,
                    &config,
                    &counters,
                    &mut monitor,
                    std::convert::identity,
                );
                frame
            };
            if channels == 3 {
                assert_eq!(render(), [0.0, 0.0, 0.25]);
            } else {
                assert_eq!(render(), [0.0, 0.0, 0.75, -0.25]);
            }
            counters.set_output_pairs(ChannelPair::default(), Some(pair));
            if channels == 3 {
                assert_eq!(render(), [0.75, -0.25, -0.1875]);
            } else {
                assert_eq!(render(), [0.75, -0.25, 0.125, -0.5]);
            }
        }
    }

    #[test]
    fn f0031_lone_output_accepts_main_or_cue_and_rejects_overlap() {
        let stereo = OutputSettings {
            cue_pair: Some(ChannelPair { left: 2, right: 3 }),
            ..Default::default()
        };
        assert_eq!(
            stereo.stream_pairs(3).unwrap(),
            (ChannelPair::default(), Some(ChannelPair::mono(2)))
        );
        assert!(stereo.stream_pairs(2).is_err());
        assert_eq!(
            OutputSettings::default().stream_pairs(1).unwrap(),
            (ChannelPair::mono(0), None)
        );
        for channels in [1, 3, 5] {
            let mono = ChannelPair::mono(channels - 1);
            let mut settings = OutputSettings {
                pair: mono,
                ..Default::default()
            };
            assert!(settings.validate().is_ok());
            assert!(settings.validate_channels(channels).is_ok());
            assert_eq!(settings.stream_pairs(channels + 1).unwrap(), (mono, None));
            settings.cue_pair = Some(mono);
            assert!(matches!(
                settings.validate_channels(channels),
                Err(IoError::OverlappingCue)
            ));
            if channels > 1 {
                settings.pair = ChannelPair::default();
                assert!(settings.validate().is_ok());
                assert!(settings.validate_channels(channels).is_ok());
                assert!(settings.validate_channels(channels - 1).is_err());
                assert_eq!(
                    settings.stream_pairs(channels + 1).unwrap(),
                    (ChannelPair::default(), Some(mono))
                );
            }
        }
    }

    #[test]
    fn f0031_output_switch_mixes_mono_before_conversion_and_silences_unused_channels() {
        for channels in [1, 3, 4, 5] {
            let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
            let (mut control, mut endpoint) = ndms_realtime::connect(
                renderer,
                GraphStamp {
                    generation: 1,
                    revision: 0,
                },
            );
            let (_, _, mut monitor) = monitor::connect();
            let counters = Counters::default();
            let first = ChannelPair::default();
            let last = ChannelPair {
                left: (channels - 1) & !1,
                right: channels - 1,
            };
            let config = OutputConfig {
                device_id: "test".into(),
                device_name: "Test".into(),
                sample_rate: 48_000,
                channels,
                pair: if channels == 1 { last } else { first },
                cue_pair: (channels > 1).then_some(last),
                buffer_frames: None,
                latency_frames: None,
                sample_format: "u16".into(),
            };
            control
                .play_after_count_in(
                    3,
                    Box::new(|main, cue| {
                        main.fill([0.75, -0.25]);
                        if let Some(cue) = cue {
                            cue.fill([0.125, -0.375]);
                        }
                    }),
                )
                .unwrap();
            let mut render = || {
                let mut frame = vec![0; usize::from(channels)];
                write_output(
                    &mut endpoint,
                    &mut frame,
                    &config,
                    &counters,
                    &mut monitor,
                    |v| (1000.0 + v * 800.0) as u16,
                );
                frame
            };
            if channels == 1 {
                assert_eq!(render(), [1200]);
                continue;
            }
            let (initial, swapped, main_only): (&[u16], &[u16], &[u16]) = match channels {
                3 => (&[1600, 800, 900], &[1100, 700, 1200], &[1000, 1000, 1200]),
                4 => (
                    &[1600, 800, 1100, 700],
                    &[1100, 700, 1600, 800],
                    &[1000, 1000, 1600, 800],
                ),
                5 => (
                    &[1600, 800, 1000, 1000, 900],
                    &[1100, 700, 1000, 1000, 1200],
                    &[1000, 1000, 1000, 1000, 1200],
                ),
                _ => unreachable!(),
            };
            assert_eq!(render(), initial);
            counters.set_output_pairs(last, Some(first));
            assert_eq!(render(), swapped);
            counters.set_output_pairs(last, None);
            assert_eq!(render(), main_only);
            assert_eq!(render(), vec![1000; usize::from(channels)]);
            assert_eq!(control.snapshot().position, 1);
        }
    }

    #[test]
    fn f2062_live_pairs_change_on_the_next_block_without_restarting() {
        let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let (mut control, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 0,
            },
        );
        let (_, _, mut monitor) = monitor::connect();
        let counters = Counters::default();
        let config = OutputConfig {
            device_id: "test".into(),
            device_name: "Test".into(),
            sample_rate: 48_000,
            channels: 6,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        control
            .play_after_count_in(
                5,
                Box::new(|main, cue| {
                    main.fill([0.25, -0.5]);
                    if let Some(cue) = cue {
                        cue.fill([0.125, -0.25]);
                    }
                }),
            )
            .unwrap();
        let mut render = || {
            let mut frame = [f32::NAN; 6];
            write_output(
                &mut endpoint,
                &mut frame,
                &config,
                &counters,
                &mut monitor,
                std::convert::identity,
            );
            frame
        };
        assert_eq!(render(), [0.25, -0.5, 0.0, 0.0, 0.0, 0.0]);

        let main = ChannelPair { left: 4, right: 1 };
        counters.set_output_pairs(main, Some(ChannelPair { left: 3, right: 0 }));
        assert_eq!(render(), [-0.25, -0.5, 0.0, 0.125, 0.25, 0.0]);

        counters.set_output_pairs(main, None);
        assert_eq!(render(), [0.0, -0.5, 0.0, 0.0, 0.25, 0.0]);
        counters.set_output_pairs(ChannelPair { left: 2, right: 2 }, None);
        assert_eq!(render(), [0.0, 0.0, -0.125, 0.0, 0.0, 0.0]);
        counters.set_output_pairs(
            ChannelPair { left: 2, right: 2 },
            Some(ChannelPair { left: 5, right: 5 }),
        );
        assert_eq!(render(), [0.0, 0.0, -0.125, 0.0, 0.0, -0.0625]);
        assert_eq!(render(), [0.0; 6]);
        assert_eq!(control.snapshot().position, 1);
        assert_eq!(counters.callback_count.load(Relaxed), 6);
    }

    #[test]
    fn f2062_live_click_changes_destination_and_gain_across_graph_replacement() {
        use ndms_engine::ClickDestination;

        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "transport": {"bpm": 120, "metronomeOn": true}
            }))
            .unwrap();
        let renderer = || Renderer::prepare(&doc, 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer(), stamp);
        let (_, _, mut monitor) = monitor::connect();
        let counters = Counters::default();
        let config = OutputConfig {
            device_id: "test".into(),
            device_name: "Test".into(),
            sample_rate: 48_000,
            channels: 6,
            pair: ChannelPair { left: 4, right: 1 },
            cue_pair: Some(ChannelPair { left: 3, right: 0 }),
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let mut render = || {
            let mut block = [f32::NAN; 6 * 16];
            write_output(
                &mut endpoint,
                &mut block,
                &config,
                &counters,
                &mut monitor,
                std::convert::identity,
            );
            block
        };
        control.play();
        let original = render();
        assert!(original[6 + 4] > 0.0);
        assert_eq!(original[6 + 3], 0.0);

        control.set_click_output(ClickDestination::Cue, 0.5);
        control.seek(0);
        let cue = render();
        assert_eq!(cue[6 + 4], 0.0);
        assert_eq!(cue[6 + 3], original[6 + 4] * 0.5);
        assert_eq!(cue[6], cue[6 + 3]);

        control.set_click_output(ClickDestination::Both, 0.5);
        let replacement = GraphStamp {
            revision: 1,
            ..stamp
        };
        control.publish(replacement, renderer()).unwrap();
        control.seek(0);
        let both = render();
        assert_eq!(control.snapshot().stamp, replacement);
        assert_eq!(both[6 + 4], original[6 + 4] * 0.5);
        assert_eq!(both[6 + 3], cue[6 + 3]);
        assert!(
            both.chunks_exact(6)
                .all(|frame| frame[2] == 0.0 && frame[5] == 0.0)
        );

        control.set_click_output(ClickDestination::Main, 0.0);
        control.seek(0);
        assert_eq!(render(), [0.0; 6 * 16]);
    }

    #[test]
    fn f2062_live_route_checks_supported_driver_lanes() {
        let supported = [true, true, false, true, true, true];
        assert!(ChannelPair { left: 4, right: 5 }.supported_by(&supported));
        assert!(ChannelPair { left: 3, right: 0 }.supported_by(&supported));
        assert!(!ChannelPair { left: 2, right: 3 }.supported_by(&supported));
        assert!(!ChannelPair { left: 5, right: 6 }.supported_by(&supported));
        assert!(ChannelPair { left: 4, right: 4 }.supported_by(&supported));
    }

    #[test]
    fn stereo_master_reads_the_final_main_mix_and_waits_for_fresh_audio_when_reopened() {
        let mut renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let gate = ndms_engine::StereoMeasureGate::default();
        let master = StereoMaster::with_gate(gate.clone());
        let stereo = renderer
            .observe_stereo_with_gate(Some(master.clone()), Some(gate.clone()))
            .unwrap();
        let (_control, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 0,
            },
        );
        let (_, _, mut monitor) = monitor::connect();
        monitor.mix = Some(Box::new(|main| main.fill([0.75, -0.25])));
        monitor.stereo = Some(master);
        let counters = Counters::default();
        let config = OutputConfig {
            device_id: "test".into(),
            device_name: "test".into(),
            sample_rate: 48_000,
            channels: 2,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: None,
            latency_frames: None,
            sample_format: "f32".into(),
        };
        let mut process = || {
            let mut output = [0.0; 1024];
            write_output(
                &mut endpoint,
                &mut output,
                &config,
                &counters,
                &mut monitor,
                |v| v,
            );
            assert_eq!(&output[..2], &[0.75, -0.25]);
        };
        process();
        assert!(stereo.measure(ndms_engine::NodeId::Master).is_none());
        gate.set_enabled(true);
        process();
        let measurement = stereo.measure(ndms_engine::NodeId::Master).unwrap();
        assert!(measurement.correlation < -0.999);
        assert!(measurement.balance < -0.5);
        assert!(measurement.level_db > -30.0);
        gate.set_enabled(false);
        process();
        gate.set_enabled(true);
        assert!(stereo.measure(ndms_engine::NodeId::Master).is_none());
        process();
        assert_eq!(
            stereo.measure(ndms_engine::NodeId::Master),
            Some(measurement)
        );
    }

    #[test]
    fn selected_pair_only_and_preserves_mapping_order() {
        let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let (_control, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 0,
            },
        );
        let mut data = [f32::NAN; 8];
        let mut render = |output: &mut [f32], main| {
            endpoint
                .begin_routed_device_callback(
                    output,
                    4,
                    ndms_realtime::DeviceOutputs { main, cue: None },
                )
                .render(
                    std::convert::identity,
                    Some(&mut |_, _, _, frames| {
                        frames.copy_from_slice(&[[0.25, -0.5], [-0.75, 1.0]]);
                    }),
                    None,
                );
        };
        render(&mut data, [3, 2]);
        assert_eq!(data, [0.0, 0.0, -0.5, 0.25, 0.0, 0.0, 1.0, -0.75]);
        render(&mut data, [0, 3]);
        assert_eq!(data, [0.25, 0.0, 0.0, -0.5, -0.75, 0.0, 0.0, 1.0]);

        for (main, expected) in [
            ([0, 3], [32772, 32768, 32768, 32766]),
            ([3, 3], [32768, 32768, 32768, 32769]),
        ] {
            let mut unsigned = [0u16; 4];
            endpoint
                .begin_routed_device_callback(
                    &mut unsigned,
                    4,
                    ndms_realtime::DeviceOutputs { main, cue: None },
                )
                .render(
                    |sample| (32768.0 + sample * 8.0) as u16,
                    Some(&mut |_, _, _, frames| frames.fill([0.5, -0.25])),
                    None,
                );
            assert_eq!(unsigned, expected);
        }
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
    fn output_preflight_rejects_mismatched_prepared_renderer_rates() {
        let document = ProjectDocument::new();
        let renderer = Renderer::prepare(&document, 44_100).unwrap();
        assert!(verify_renderer_rate(44_100, renderer.sample_rate()).is_ok());
        assert!(matches!(
            verify_renderer_rate(48_000, renderer.sample_rate()),
            Err(IoError::RendererRateMismatch {
                renderer_rate: 44_100.0,
                output_rate: 48_000
            })
        ));
    }

    #[test]
    fn session_count_in_clock_latches_the_first_render_callback_host_time() {
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({"formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":0}}]}))
            .unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let (control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let (monitor, audition, mut monitor_endpoint) = monitor::connect();
        let mut out = Output {
            #[cfg(target_os = "macos")]
            workgroup_host: Default::default(),
            stream: None,
            control,
            monitor,
            audition,
            config: OutputConfig {
                device_id: "synthetic".into(),
                device_name: "Synthetic stereo".into(),
                sample_rate: 48_000,
                channels: 2,
                pair: ChannelPair::default(),
                cue_pair: None,
                buffer_frames: None,
                latency_frames: None,
                sample_format: "f32".into(),
            },
            counters: Arc::new(Counters::default()),
        };
        let clock = RecordingClock::default();
        out.counters.callback_host_time.store(10_000, Relaxed);
        let click = out.clocked_count_in_mixer(
            clock.clone(),
            Box::new(|main, _| main.fill([0.125, -0.125])),
        );
        out.control()
            .play_after_session_count_in(stamp, 0, (0, 0), 5, click)
            .unwrap();
        assert_eq!(clock.host_time(), None);

        let mut render = |timestamp, samples: &mut [f32]| {
            out.counters.callback_host_time.store(timestamp, Relaxed);
            write_output(
                &mut endpoint,
                samples,
                &out.config,
                &out.counters,
                &mut monitor_endpoint,
                |n| n,
            );
        };
        render(20_000, &mut []);
        assert_eq!(clock.host_time(), None);
        let mut prefix = [0.0; 6];
        render(30_000, &mut prefix);
        assert_eq!(prefix, [0.125, -0.125, 0.125, -0.125, 0.125, -0.125]);
        assert_eq!(clock.host_time(), Some(30_000));
        let mut tail = [0.0; 8];
        render(40_000, &mut tail);
        assert_eq!(tail, [0.125, -0.125, 0.125, -0.125, 0., 0., 0., 0.]);
        assert_eq!(clock.host_time(), Some(30_000));
        assert_eq!(out.control.snapshot().position, 2);

        let rolling = RecordingClock::default();
        assert!(
            out.arm_rolling_capture(stamp, None, rolling.clone(), None)
                .unwrap()
                .is_none()
        );
        assert_eq!(rolling.rolling_anchor(), None);
        for (timestamp, samples) in [(50_000, 0), (60_000, 4), (70_000, 4)] {
            out.counters.callback_host_time.store(timestamp, Relaxed);
            write_output(
                &mut endpoint,
                &mut [0.0; 4][..samples],
                &out.config,
                &out.counters,
                &mut monitor_endpoint,
                |n| n,
            );
            assert_eq!(
                rolling.rolling_anchor(),
                (samples != 0).then_some(InputClock {
                    frame: 2,
                    host_time: 60_000
                })
            );
        }
        assert_eq!(out.control.snapshot().position, 6);
    }

    #[test]
    fn callbacks_report_each_observed_hardware_quantum() {
        let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        let (_, _, mut monitor) = monitor::connect();
        let counters = Counters::default();
        let config = OutputConfig {
            device_id: "synthetic".into(),
            device_name: "Synthetic stereo".into(),
            sample_rate: 48_000,
            channels: 2,
            pair: ChannelPair::default(),
            cue_pair: None,
            buffer_frames: Some(64),
            latency_frames: None,
            sample_format: "f32".into(),
        };
        for (index, frames) in [64, 128, 512].into_iter().enumerate() {
            let mut samples = vec![f32::NAN; frames * 2];
            write_output(
                &mut endpoint,
                &mut samples,
                &config,
                &counters,
                &mut monitor,
                |sample| sample,
            );
            assert!(samples.iter().all(|sample| *sample == 0.0));
            assert_eq!(counters.callback_frames.load(Relaxed), frames as u32);
            assert_eq!(counters.callback_count.load(Relaxed), index as u64 + 1);
        }
        assert_eq!(control.snapshot().sample_rate, 48_000.0);
    }

    #[test]
    fn invalid_settings_are_explicit() {
        let settings = OutputSettings {
            sample_rate: Some(0),
            ..Default::default()
        };
        assert!(matches!(
            Output::negotiate(&settings),
            Err(IoError::ZeroSetting {
                setting: "sample rate"
            })
        ));
        assert!(ChannelPair { left: 0, right: 0 }.validate(1).is_ok());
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
