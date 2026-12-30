// SPDX-License-Identifier: AGPL-3.0-only

//! Control and offline processing API for explicitly selected isolated plugins.
//! The caller supplies trusted worker executables. Project manifests do not launch workers.

use std::{fmt, io, str::FromStr};

use serde::{Deserialize, Serialize};

pub mod automation;
mod nota_state;
pub use nota_state::nota_state;

#[cfg(unix)]
mod approval;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[path = "approval/windows.rs"]
mod approval;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
#[doc(hidden)]
pub use approval::WorkerExecutable;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod authority;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use authority::{ApprovedBinary, StagedBinary};
mod registered;
pub use registered::{RegisteredUnit, UnitKey, UnitSource};

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod client;

#[cfg(target_os = "macos")]
pub fn transparent_editor_probe() -> bool {
    std::env::var_os("NDMS_ABI_TRANSPARENT_EDITORS").is_some_and(|flag| flag == "1")
}
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod playback;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use client::{
    OpenCancellation, PluginHost, probe, probe_binary, registered_units, scan, scan_binary,
    scan_binary_cancellable,
};
#[cfg(unix)]
pub use playback::{AudioUnitTarget, AudioUnitWorkgroups};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use playback::{
    ParameterTouches, PlaybackConfig, PluginCommand, PluginControl, PluginEffect, PluginEvent,
    prepare_playback_for_callback, start_binary_playback_for_callback, start_playback,
    start_playback_for_callback,
};

#[doc(hidden)]
mod editor_keys;
pub use editor_keys::{EditorKeyEvent, EditorKeyRouter, MAX_EDITOR_KEYS, editor_key_token};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod processing_observer;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub use processing_observer::ProcessingObserver;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod windows_support;
pub mod wire;

/// Changes that the host did not ask for since the last read, such as a knob in the plug-in's
/// own window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorMoves {
    /// Parameter IDs with their current values.
    pub values: Vec<(u32, f32)>,
    /// Parameters that the hand took (`true`) or let go (`false`) in the window, in order.
    pub gestures: Vec<(u32, bool)>,
    /// The plug-in reported changed settings that its parameters may not show.
    pub state_changed: bool,
}

pub const BLOCK_FRAMES: usize = 64;
pub type AudioBlock = [[f32; 2]; BLOCK_FRAMES];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginLoop {
    pub beats: [f64; 2],
    pub samples: [i64; 2],
}

/// Musical position of the first input sample, independent of plugin latency.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTransport {
    pub sample_position: i64,
    pub beat_position: f64,
    pub tempo: f64,
    pub numerator: u32,
    pub denominator: u32,
    pub playing: bool,
    pub loop_region: Option<PluginLoop>,
}

impl PluginTransport {
    /// Native hosts flag seeks, starts, stops and cycle edits, including a loop wrap.
    pub fn changed_since(self, previous: Option<Self>) -> bool {
        previous.is_none_or(|last| {
            let advance = if last.playing { BLOCK_FRAMES as i64 } else { 0 };
            last.playing != self.playing
                || last.loop_region != self.loop_region
                || last.sample_position.checked_add(advance) != Some(self.sample_position)
        })
    }

    pub fn bar_start(self) -> f64 {
        let length = 4.0 * f64::from(self.numerator) / f64::from(self.denominator);
        (self.beat_position / length).floor() * length
    }

    pub fn validate(self) -> Result<(), PluginError> {
        if self.beat_position.is_finite()
            && self.tempo.is_finite()
            && self.tempo > 0.0
            && (1..=i32::MAX as u32).contains(&self.numerator)
            && (1..=i32::MAX as u32).contains(&self.denominator)
            && self.bar_start().is_finite()
            && self.loop_region.is_none_or(|region| {
                let [start, end] = region.beats;
                start.is_finite()
                    && end.is_finite()
                    && start < end
                    && region.samples[0] < region.samples[1]
            })
        {
            Ok(())
        } else {
            Err(PluginError::InvalidRequest("invalid block transport"))
        }
    }
}

/// The format of one explicitly selected native binary or bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BinaryFormat {
    Au,
    Vst2,
    Vst3,
}

impl FromStr for BinaryFormat {
    type Err = PluginError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "au" => Ok(Self::Au),
            "vst2" => Ok(Self::Vst2),
            "vst3" => Ok(Self::Vst3),
            _ => Err(PluginError::InvalidRequest("expected au, vst2 or vst3")),
        }
    }
}

/// Parsed AUv2 effect codes. The stock Low Pass has a separate, non-binary identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AuEffectId {
    kind: [u8; 4],
    subtype: [u8; 4],
    manufacturer: [u8; 4],
}

/// Stable component identity. A binary identity alone never authorizes loading a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PluginId {
    AppleLowPass,
    AuEffect(AuEffectId),
    AuInstrument {
        subtype: [u8; 4],
        manufacturer: [u8; 4],
    },
    Vst2(u32),
    Vst3([u8; 16]),
}

impl PluginId {
    /// Core Audio component type, subtype and manufacturer in FourCC byte order.
    pub fn audio_unit_codes(self) -> Option<[[u8; 4]; 3]> {
        match self {
            Self::AppleLowPass => Some([*b"aufx", *b"lpas", *b"appl"]),
            Self::AuEffect(id) => Some([id.kind, id.subtype, id.manufacturer]),
            Self::AuInstrument {
                subtype,
                manufacturer,
            } => Some([*b"aumu", subtype, manufacturer]),
            Self::Vst2(_) | Self::Vst3(_) => None,
        }
    }

    /// AU types fix the slot. VST roles come from the scanned descriptor.
    pub fn supports_role(self, instrument: bool) -> bool {
        match self {
            Self::AppleLowPass | Self::AuEffect(_) => !instrument,
            Self::AuInstrument { .. } => instrument,
            Self::Vst2(_) | Self::Vst3(_) => true,
        }
    }

    /// Stable parameter id written for this backend's hosted automation.
    pub fn automation_parameter_id(self, id: u32) -> String {
        match self {
            Self::Vst2(_) => format!("vst2-p{id}"),
            _ => id.to_string(),
        }
    }

    /// Accept both Nota's VST2 id and numeric ids written by earlier NDMS builds.
    pub fn automation_parameter_number(self, id: &str) -> Option<u32> {
        let digits = match self {
            Self::Vst2(_) => id.strip_prefix("vst2-p").unwrap_or(id),
            _ => id,
        };
        digits.parse().ok()
    }

    pub fn binary_format(self) -> Option<BinaryFormat> {
        match self {
            Self::AppleLowPass => None,
            Self::AuEffect(_) | Self::AuInstrument { .. } => Some(BinaryFormat::Au),
            Self::Vst2(_) => Some(BinaryFormat::Vst2),
            Self::Vst3(_) => Some(BinaryFormat::Vst3),
        }
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AppleLowPass | Self::AuEffect(_) | Self::AuInstrument { .. } => {
                let [kind, subtype, manufacturer] = self.audio_unit_codes().ok_or(fmt::Error)?;
                write!(
                    formatter,
                    "au:{}:{}:{}",
                    String::from_utf8_lossy(&kind),
                    String::from_utf8_lossy(&subtype),
                    String::from_utf8_lossy(&manufacturer)
                )
            }
            Self::Vst2(id) => write!(formatter, "vst2:{id:08x}"),
            Self::Vst3(id) => {
                formatter.write_str("vst3:")?;
                for byte in id {
                    write!(formatter, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    }
}

impl FromStr for PluginId {
    type Err = PluginError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == "au:aufx:lpas:appl" {
            return Ok(Self::AppleLowPass);
        }
        let unsupported = || PluginError::UnsupportedId(value.to_owned());
        if let Some(id) = value.strip_prefix("au:") {
            let (kind, id) = id.split_once(':').ok_or_else(unsupported)?;
            let (subtype, manufacturer) = id.split_once(':').ok_or_else(unsupported)?;
            let fourcc = |value: &str| {
                let value: [u8; 4] = value.as_bytes().try_into().map_err(|_| unsupported())?;
                if !value
                    .iter()
                    .all(|byte| matches!(byte, b' '..=b'~') && *byte != b':')
                {
                    return Err(unsupported());
                }
                Ok(value)
            };
            let subtype = fourcc(subtype)?;
            let manufacturer = fourcc(manufacturer)?;
            return match kind {
                "aumu" => Ok(Self::AuInstrument {
                    subtype,
                    manufacturer,
                }),
                "aufx" | "aumf" => Ok(Self::AuEffect(AuEffectId {
                    kind: fourcc(kind)?,
                    subtype,
                    manufacturer,
                })),
                _ => Err(unsupported()),
            };
        }
        let (format, hex) = value.split_once(':').ok_or_else(unsupported)?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(unsupported());
        }
        match (format, hex.len()) {
            ("vst2", 8) => u32::from_str_radix(hex, 16)
                .map(Self::Vst2)
                .map_err(|_| unsupported()),
            ("vst3", 32) => {
                let mut bytes = [0; 16];
                for (index, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
                        .map_err(|_| unsupported())?;
                }
                Ok(Self::Vst3(bytes))
            }
            _ => Err(unsupported()),
        }
    }
}

impl TryFrom<String> for PluginId {
    type Error = PluginError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<PluginId> for String {
    fn from(value: PluginId) -> Self {
        value.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidechainInput {
    Mono,
    Stereo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<SidechainInput>,
    #[serde(default)]
    pub instrument: bool,
    pub id: PluginId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Format-specific category metadata, when reported by the plug-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub version: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInfo {
    pub descriptor: PluginDescriptor,
    /// The exact rate accepted by the native prepare operation.
    #[serde(with = "wire::sample_rate")]
    pub sample_rate: f64,
    /// The native plugin delay. The future realtime bridge must add its own buffering delay.
    pub latency_frames: u32,
    pub parameter_timing: ParameterTiming,
    /// Older v3 workers accept SetOffline but cannot report mode-dependent latency.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_offline_info: bool,
    #[serde(default)]
    pub instrument: bool,
    pub parameters: Vec<ParameterInfo>,
}

/// The native editor window in the hosting process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorInfo {
    pub worker_pid: u32,
    pub window_number: i64,
    /// Logical size of the content view in points.
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// Whether the current native responder accepts text input.
    #[serde(default)]
    pub text_input: bool,
}

/// Observable state of a backend implementing the hosted sleep policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingStatus {
    pub automatic: bool,
    pub held_by_editor: bool,
    pub idle: bool,
    pub native_blocks: u64,
}

/// Finest parameter change timing that the native effect has verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterTiming {
    BlockStart,
    SampleOffset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParameterInfo {
    pub id: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterEvent {
    pub id: u32,
    pub frame_offset: u32,
    pub value: f32,
}

/// A MIDI 1.0 channel message at a sample offset within one worker block.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MidiEvent {
    pub frame_offset: u32,
    pub data: [u8; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_id: Option<i32>,
}

impl MidiEvent {
    pub fn is_valid(self) -> bool {
        let [status, first, second] = self.data;
        self.frame_offset < BLOCK_FRAMES as u32
            && (0x80..0xf0).contains(&status)
            && first < 128
            && second < 128
            && (!matches!(status & 0xf0, 0xc0 | 0xd0) || second == 0)
            && self
                .note_id
                .is_none_or(|id| id >= 0 && matches!(status & 0xf0, 0x80 | 0x90))
    }
}

/// Serialized native preset for the matching component. This does not contain DSP history.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginState {
    id: PluginId,
    #[serde(with = "state_bytes")]
    bytes: Vec<u8>,
}

/// Small states stay number lists, which older v3 workers read. Larger ones are Base64 text.
mod state_bytes {
    use std::fmt;

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde::{Deserializer, Serialize, Serializer, de};

    const MAX_LIST_BYTES: usize = 32 * 1024;

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], out: S) -> Result<S::Ok, S::Error> {
        if bytes.len() <= MAX_LIST_BYTES {
            bytes.serialize(out)
        } else {
            out.serialize_str(&STANDARD.encode(bytes))
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<u8>, D::Error> {
        struct Bytes;

        impl<'de> de::Visitor<'de> for Bytes {
            type Value = Vec<u8>;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("plug-in state bytes")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Vec<u8>, E> {
                STANDARD.decode(text).map_err(E::custom)
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut list: A) -> Result<Vec<u8>, A::Error> {
                let mut bytes = Vec::new();
                while let Some(byte) = list.next_element()? {
                    bytes.push(byte);
                }
                Ok(bytes)
            }
        }

        input.deserialize_any(Bytes)
    }
}

impl PluginState {
    /// The largest state that NDMS saves for a plug-in: as large as any other saved device state.
    pub const MAX_BYTES: usize = 128 * 1024 * 1024;

    pub fn from_bytes(id: PluginId, bytes: Vec<u8>) -> Result<Self, PluginError> {
        let state = Self { id, bytes };
        state.validate_for(id)?;
        Ok(state)
    }

    pub fn plugin_id(&self) -> PluginId {
        self.id
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[doc(hidden)]
    pub fn validate_for(&self, id: PluginId) -> Result<(), PluginError> {
        if self.id != id || self.bytes.is_empty() || self.bytes.len() > Self::MAX_BYTES {
            return Err(PluginError::InvalidState);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin ID is outside the approved set: {0}")]
    UnsupportedId(String),
    #[error("invalid plugin state")]
    InvalidState,
    #[error("invalid plugin request: {0}")]
    InvalidRequest(&'static str),
    #[error("plugin worker timed out")]
    Timeout,
    #[error("plugin request was cancelled")]
    Cancelled,
    #[error("plugin worker exited with {0}")]
    WorkerExit(std::process::ExitStatus),
    #[error("plugin worker failed: {0}")]
    Worker(String),
    #[error("plugin worker rejected the request: {0}")]
    Rejected(String),
    #[error("plugin worker protocol: {0}")]
    Protocol(&'static str),
    #[error("plugin worker I/O: {0}")]
    Io(#[from] io::Error),
    #[error("plugin worker JSON: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn malformed_transport_cannot_reach_the_native_host() {
        let valid = PluginTransport {
            sample_position: 0,
            beat_position: 0.0,
            tempo: 120.0,
            numerator: 4,
            denominator: 4,
            playing: true,
            loop_region: None,
        };
        valid.validate().unwrap();
        for invalid in [
            PluginTransport {
                tempo: f64::NAN,
                ..valid
            },
            PluginTransport {
                beat_position: f64::INFINITY,
                ..valid
            },
            PluginTransport {
                denominator: 0,
                ..valid
            },
            PluginTransport {
                numerator: u32::MAX,
                ..valid
            },
            PluginTransport {
                loop_region: Some(PluginLoop {
                    beats: [0.0, 1.0],
                    samples: [1, 1],
                }),
                ..valid
            },
            PluginTransport {
                loop_region: Some(PluginLoop {
                    beats: [1.0, 0.0],
                    samples: [0, 64],
                }),
                ..valid
            },
        ] {
            assert!(invalid.validate().is_err());
        }
    }
}
