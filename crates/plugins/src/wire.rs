// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{ParameterEvent, PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState};

const MAGIC: [u8; 4] = *b"NDP1";
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
pub const MAX_EVENTS: usize = 64;
pub const WORKER_ARGUMENT: &str = "--worker-v1";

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
    Process {
        input: Vec<[f32; 2]>,
        events: Vec<ParameterEvent>,
    },
    GetParameter {
        id: u32,
    },
    SetParameter {
        id: u32,
        value: f32,
    },
    SaveState,
    RestoreState(PluginState),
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
    State(PluginState),
    Done,
    Error(String),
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
