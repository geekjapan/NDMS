// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    BinaryFormat, EditorInfo, EditorKeyEvent, MidiEvent, ParameterEvent, PluginDescriptor,
    PluginError, PluginId, PluginInfo, PluginState, ProcessingStatus,
};

const MAGIC: [u8; 4] = *b"NDP3";
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
pub const MAX_EVENTS: usize = 64;
pub const MAX_MIDI_EVENTS: usize = 128;
pub const WORKER_ARGUMENT: &str = "--worker-v3";

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Scan,
    Probe {
        id: PluginId,
    },
    Open {
        id: PluginId,
        sample_rate: u32,
    },
    ScanBinary {
        format: BinaryFormat,
        path: PathBuf,
    },
    ProbeBinary {
        id: PluginId,
        path: PathBuf,
    },
    OpenBinary {
        id: PluginId,
        path: PathBuf,
        sample_rate: u32,
    },
    Process {
        input: Vec<[f32; 2]>,
        events: Vec<ParameterEvent>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        midi: Vec<MidiEvent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<crate::PluginTransport>,
    },
    GetParameter {
        id: u32,
    },
    ParameterText {
        id: u32,
    },
    TakeLastTouched,
    SetSleepMode {
        automatic: bool,
    },
    SetParameter {
        id: u32,
        value: f32,
    },
    SaveState,
    RestoreState(PluginState),
    Reset,
    SetOffline {
        offline: bool,
        // Existing v3 requests expect Done. Opt in to Info for mode-dependent latency.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        return_info: bool,
    },
    OpenEditor,
    EditorStatus,
    SetEditorHold {
        held: bool,
    },
    ProcessingStatus,
    ServiceEditor {
        claimed: Vec<i32>,
    },
    CloseEditor,
    Close,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "result",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    Catalog(Vec<PluginDescriptor>),
    Info(PluginInfo),
    Audio(Vec<[f32; 2]>),
    Parameter(f32),
    ParameterText(String),
    LastTouched(Option<u32>),
    State(PluginState),
    Editor(Option<EditorInfo>),
    ProcessingStatus(ProcessingStatus),
    EditorEvents {
        window: Option<EditorInfo>,
        events: Vec<EditorKeyEvent>,
    },
    Done,
    Error(String),
    Rejected(String),
}

/// Resolves only the explicitly selected artifact. The caller grants permission to run its code.
pub fn select_binary(format: BinaryFormat, path: &Path) -> Result<PathBuf, PluginError> {
    let artifact = path.canonicalize()?;
    let metadata = artifact.metadata()?;
    let extension = artifact.extension().and_then(|value| value.to_str());
    let valid = match format {
        BinaryFormat::Vst3 => metadata.is_dir() && extension == Some("vst3"),
        BinaryFormat::Vst2 => {
            metadata.is_file() && matches!(extension, Some("dylib" | "so" | "dll"))
        }
    };
    if !valid {
        return Err(PluginError::InvalidRequest(
            "selected path does not match the plugin format",
        ));
    }
    Ok(artifact)
}

pub fn read<T: DeserializeOwned>(reader: &mut impl Read) -> Result<Option<T>, PluginError> {
    let mut header = [0; 8];
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    reader.read_exact(&mut header[1..])?;
    if header[..4] != MAGIC {
        return Err(PluginError::Protocol("unsupported wire header"));
    }
    let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(PluginError::Protocol("message too large"));
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub fn write(writer: &mut impl Write, message: &impl Serialize) -> Result<(), PluginError> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(PluginError::Protocol("message too large"));
    }
    writer.write_all(&MAGIC)?;
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}
