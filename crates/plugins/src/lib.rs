// SPDX-License-Identifier: AGPL-3.0-only

//! Control and offline processing API for explicitly selected isolated plugins.
//! The caller supplies trusted worker executables. Project manifests do not launch workers.

use std::{fmt, io, str::FromStr};

use serde::{Deserialize, Serialize};

#[cfg(unix)]
mod client;
#[cfg(unix)]
pub use client::{PluginHost, probe, scan};

#[doc(hidden)]
pub mod wire;

pub const BLOCK_FRAMES: usize = 64;
pub type AudioBlock = [[f32; 2]; BLOCK_FRAMES];

/// Stable component ID for a plugin that this host is approved to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginId {
    #[serde(rename = "au:aufx:lpas:appl")]
    AppleLowPass,
}

impl fmt::Display for PluginId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AppleLowPass => formatter.write_str("au:aufx:lpas:appl"),
        }
    }
}

impl FromStr for PluginId {
    type Err = PluginError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "au:aufx:lpas:appl" => Ok(Self::AppleLowPass),
            _ => Err(PluginError::UnsupportedId(value.to_owned())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub id: PluginId,
    pub name: String,
    pub version: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInfo {
    pub descriptor: PluginDescriptor,
    pub sample_rate: u32,
    /// The native plugin delay. The future realtime bridge must add its own buffering delay.
    pub latency_frames: u32,
    pub parameter_timing: ParameterTiming,
    pub parameters: Vec<ParameterInfo>,
}

/// Finest parameter change timing that the native effect has verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterTiming {
    BlockStart,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParameterInfo {
    pub id: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterEvent {
    pub id: u32,
    pub frame_offset: u32,
    pub value: f32,
}

/// Serialized native preset for the matching component. This does not contain DSP history.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginState {
    id: PluginId,
    bytes: Vec<u8>,
}

impl PluginState {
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
        if self.id != id || self.bytes.is_empty() || self.bytes.len() > 32 * 1024 {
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
    #[error("plugin worker exited with {0}")]
    WorkerExit(std::process::ExitStatus),
    #[error("plugin worker failed: {0}")]
    Worker(String),
    #[error("plugin worker protocol: {0}")]
    Protocol(&'static str),
    #[error("plugin worker I/O: {0}")]
    Io(#[from] io::Error),
    #[error("plugin worker JSON: {0}")]
    Json(#[from] serde_json::Error),
}
