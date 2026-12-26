// SPDX-License-Identifier: AGPL-3.0-only
// Project route fields follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::SessionError;
use crate::edit::object;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MidiInputPort {
    pub uid: String,
    pub channels: u16,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiInputRouting {
    All(u16),
    Ports(Vec<MidiInputPort>),
}

impl MidiInputRouting {
    pub fn from_track(track: &Value) -> Self {
        if !track["midiInputs"].is_null() {
            return Self::Ports(
                track["midiInputs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(16)
                    .filter_map(|port| {
                        Some(MidiInputPort {
                            uid: port["uid"].as_str()?.to_owned(),
                            channels: u16::try_from(port["channels"].as_u64()?).ok()?,
                        })
                    })
                    .collect(),
            );
        }
        let legacy = if track["midiInputChannel"].is_null() {
            u16::MAX
        } else {
            match track["midiInputChannel"].as_u64() {
                Some(0) => u16::MAX,
                Some(channel @ 1..=16) => 1 << (channel - 1),
                _ => 0,
            }
        };
        if let Some(uid) = track["midiInputUid"].as_str().filter(|uid| !uid.is_empty()) {
            return Self::Ports(vec![MidiInputPort {
                uid: uid.to_owned(),
                channels: legacy,
            }]);
        }
        let mask = if track["midiInputUid"].as_str().is_none() && !track["midiInputUid"].is_null() {
            0
        } else if track["midiInputAllChannels"].is_null() {
            legacy
        } else {
            track["midiInputAllChannels"]
                .as_u64()
                .and_then(|mask| u16::try_from(mask).ok())
                .unwrap_or(0)
        };
        Self::All(mask)
    }

    /// Mask for one source already chosen by the owner; None means a built-in virtual input.
    pub fn channels_for(&self, uid: Option<&str>) -> u16 {
        match self {
            Self::All(mask) => *mask,
            Self::Ports(ports) => uid.map_or(0, |uid| {
                ports
                    .iter()
                    .filter(|port| port.uid == uid)
                    .fold(0, |mask, port| mask | port.channels)
            }),
        }
    }

    /// Use the original project channel field whenever one channel is selected.
    pub fn write_all_channels(row: &mut serde_json::Map<String, Value>, channels: u16) {
        for key in [
            "midiInputs",
            "midiInputUid",
            "midiInputChannel",
            "midiInputAllChannels",
        ] {
            row.remove(key);
        }
        if channels.is_power_of_two() {
            row.insert(
                "midiInputChannel".into(),
                json!(channels.trailing_zeros() + 1),
            );
        } else if channels != u16::MAX {
            row.insert("midiInputAllChannels".into(), json!(channels));
        }
    }

    pub(crate) fn apply(&self, track: &mut Value) -> Result<(), SessionError> {
        if track["type"] != 1 {
            return Err(SessionError::InvalidEdit(
                "MIDI input requires an instrument track",
            ));
        }
        let valid = match self {
            Self::All(channels) => *channels != 0,
            Self::Ports(ports) => {
                !ports.is_empty()
                    && ports.len() <= 16
                    && ports.iter().enumerate().all(|(index, port)| {
                        port.channels != 0
                            && !port.uid.is_empty()
                            && port.uid.len() <= 128
                            && !port
                                .uid
                                .chars()
                                .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
                            && !ports[..index].iter().any(|prior| prior.uid == port.uid)
                    })
            }
        };
        if !valid {
            return Err(SessionError::InvalidEdit("invalid MIDI input route"));
        }
        if Self::from_track(track) == *self {
            return Ok(());
        }
        let row = object(track, "track")?;
        match self {
            Self::All(channels) => Self::write_all_channels(row, *channels),
            Self::Ports(ports) => {
                Self::write_all_channels(row, u16::MAX);
                row.insert("midiInputs".into(), json!(ports));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn single_channel_and_mixed_masks_survive_subsequent_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1}]}))
            .unwrap();
        for (index, mask) in [0x10, 0x8010, 0x8000, u16::MAX].into_iter().enumerate() {
            let route = MidiInputRouting::All(mask);
            let mut manifest = project.manifest().clone();
            route.apply(&mut manifest["tracks"][0]).unwrap();
            let path = dir.path().join(format!("save-{index}.nota"));
            ndms_storage::save_as(&project.with_manifest(manifest).unwrap(), &path).unwrap();
            project = ProjectDocument::open(&path).unwrap();
            let track = &project.manifest()["tracks"][0];
            assert_eq!(MidiInputRouting::from_track(track), route);
            if mask.is_power_of_two() {
                assert_eq!(track["midiInputChannel"], mask.trailing_zeros() + 1);
                assert!(track["midiInputAllChannels"].is_null());
            }
        }
    }
}
