// SPDX-License-Identifier: AGPL-3.0-only
// Wire fields adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashSet;

use ndms_session::{DeviceId, DeviceKind, ProjectSession, Stamp};
use serde_json::{Value, json};

use super::{index, track_at};

#[derive(Clone, Copy, Debug)]
pub enum CustomDeviceStatus {
    Running,
    NoProgram,
    Untrusted,
    Faulted,
}

impl CustomDeviceStatus {
    fn wire(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::NoProgram => "no program",
            Self::Untrusted => "untrusted",
            Self::Faulted => "stopped by a fault",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ApprovedDeviceSource {
    pub stamp: Stamp,
    pub device: DeviceId,
    pub source: Option<String>,
    pub draft: Option<String>,
    pub state: CustomDeviceStatus,
    pub params: Vec<String>,
}

pub(crate) fn validate(entries: &[ApprovedDeviceSource]) -> bool {
    let mut seen = HashSet::new();
    entries.len() <= 8
        && entries.iter().all(|entry| {
            seen.insert(entry.device)
                && [&entry.source, &entry.draft]
                    .into_iter()
                    .all(|text| text.as_ref().is_none_or(|text| text.len() <= 64 * 1024))
                && entry.params.len() <= 64
                && entry.params.iter().all(|param| param.len() <= 256)
        })
}

pub(crate) fn read(
    args: &Value,
    session: &ProjectSession,
    entries: &[ApprovedDeviceSource],
) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let slot = index(args, "deviceIndex")?;
    if node["devices"][slot]["builtinKind"] != 28 {
        return Err("The selected insert is not a Custom audio effect".into());
    }
    let device = session
        .device_id(track, DeviceKind::Audio, slot)
        .ok_or("Unknown audio effect")?;
    let published = entries
        .iter()
        .find(|entry| entry.device == device && entry.stamp == session.stamp())
        .ok_or("No current approved source for this device")?;
    Ok(
        json!({"trackId":track,"deviceIndex":slot,"source":published.source,"draft":published.draft,
        "state":published.state.wire(),"params":published.params}),
    )
}
