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
    /// The track fields that hold a route.
    pub const FIELDS: [&'static str; 4] = [
        "midiInputs",
        "midiInputUid",
        "midiInputChannel",
        "midiInputAllChannels",
    ];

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
        for key in Self::FIELDS {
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
                ports.len() <= 16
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
                // An explicit empty list means no input. Keep project metadata on its UID.
                let saved = row.get("midiInputs").and_then(Value::as_array);
                let routes = ports
                    .iter()
                    .map(|port| {
                        let mut route = saved
                            .and_then(|rows| rows.iter().find(|entry| entry["uid"] == port.uid))
                            .cloned()
                            .unwrap_or_else(|| json!({"uid":port.uid}));
                        route["channels"] = json!(port.channels);
                        route
                    })
                    .collect();
                Self::write_all_channels(row, u16::MAX);
                row.insert("midiInputs".into(), Value::Array(routes));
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
    fn editing_channels_keeps_each_ports_saved_name_and_unknown_fields_by_uid() {
        let mut track = json!({"type":1,"midiInputs":[
            {"uid":"a","name":"Keys","channels":1,"extra":{"version":3}},
            {"uid":"b","name":"Pads","channels":2}
        ]});
        MidiInputRouting::Ports(vec![
            MidiInputPort {
                uid: "b".into(),
                channels: 4,
            },
            MidiInputPort {
                uid: "a".into(),
                channels: 5,
            },
            MidiInputPort {
                uid: "c".into(),
                channels: 8,
            },
        ])
        .apply(&mut track)
        .unwrap();
        assert_eq!(
            track["midiInputs"],
            json!([
                {"uid":"b","name":"Pads","channels":4},
                {"uid":"a","name":"Keys","channels":5,"extra":{"version":3}},
                {"uid":"c","channels":8}
            ])
        );
    }

    #[test]
    fn empty_ports_remain_silent_until_all_inputs_is_explicitly_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"midiInputUid":"keys","midiInputChannel":2}]}))
            .unwrap();
        for (file, route, expected) in [
            ("off.nota", MidiInputRouting::Ports(Vec::new()), 0),
            ("all.nota", MidiInputRouting::All(u16::MAX), u16::MAX),
        ] {
            let mut manifest = project.manifest().clone();
            route.apply(&mut manifest["tracks"][0]).unwrap();
            let path = dir.path().join(file);
            ndms_storage::save_as(&project.with_manifest(manifest).unwrap(), &path).unwrap();
            project = ProjectDocument::open(&path).unwrap();
            let reopened = MidiInputRouting::from_track(&project.manifest()["tracks"][0]);
            assert_eq!(reopened, route);
            for uid in [Some("keys"), Some("other"), None] {
                assert_eq!(reopened.channels_for(uid), expected);
            }
        }
    }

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
