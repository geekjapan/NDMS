// SPDX-License-Identifier: AGPL-3.0-only
// Mapping records follow Nota MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::Candidate;
use crate::session_slots::scene_count;
use crate::{ProjectSession, SessionError, TrackId};

pub(crate) const SLOT: i64 = 25;
pub(crate) const SCENE: i64 = 26;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum LaunchTarget {
    Slot { track: TrackId, scene: usize },
    Scene(usize),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum LaunchSource {
    Cc { channel: u8, number: u8 },
    Note { channel: u8, number: u8 },
    Gamepad(i32),
    Phone { number: u8, scope: Option<TrackId> },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct LaunchMapping {
    pub source: LaunchSource,
    pub min: f64,
    pub max: f64,
    pub invert: bool,
}

impl LaunchMapping {
    pub fn new(source: LaunchSource) -> Self {
        Self {
            source,
            min: 0.0,
            max: 1.0,
            invert: false,
        }
    }

    pub(crate) fn valid(self) -> bool {
        !matches!(self.source, LaunchSource::Phone { .. }) && self.valid_control()
    }

    pub(crate) fn valid_control(self) -> bool {
        let valid_source = match self.source {
            LaunchSource::Phone { number, scope } => match number {
                1..=8 => scope.is_none(),
                20 | 21 | 30 | 31 => true,
                _ => false,
            },
            LaunchSource::Cc { channel, number } => channel < 16 && number < 120,
            LaunchSource::Note { channel, number } => channel < 16 && number < 128,
            LaunchSource::Gamepad(number) => {
                matches!(number, -2005..=-2000 | -1003..=-1000 | 1..=65535)
            }
        };
        valid_source && (0.0..=1.0).contains(&self.min) && (0.0..=1.0).contains(&self.max)
    }

    pub(crate) fn wire_source(self) -> (u8, u8, i32) {
        match self.source {
            LaunchSource::Cc { channel, number } => (0, channel, i32::from(number)),
            LaunchSource::Note { channel, number } => (1, channel, i32::from(number)),
            LaunchSource::Gamepad(number) => (2, 0, number),
            LaunchSource::Phone { number, .. } => (3, 0, i32::from(number)),
        }
    }

    pub(crate) fn read(row: &Value) -> Option<Self> {
        let channel = || u8::try_from(row.get("Channel").map_or(Some(0), Value::as_u64)?).ok();
        let number = row["Number"].as_i64()?;
        let source = match row.get("SourceKind").map_or(Some(0), Value::as_u64)? {
            0 => LaunchSource::Cc {
                channel: channel()?,
                number: u8::try_from(number).ok()?,
            },
            1 => LaunchSource::Note {
                channel: channel()?,
                number: u8::try_from(number).ok()?,
            },
            2 => LaunchSource::Gamepad(i32::try_from(number).ok()?),
            _ => return None,
        };
        Self::read_range(row, source)
    }

    pub(crate) fn read_range(row: &Value, source: LaunchSource) -> Option<Self> {
        let mapping = Self {
            source,
            min: row.get("RangeMin").map_or(Some(0.0), Value::as_f64)?,
            max: row.get("RangeMax").map_or(Some(1.0), Value::as_f64)?,
            invert: row.get("Invert").map_or(Some(false), Value::as_bool)?,
        };
        mapping.valid_control().then_some(mapping)
    }
}

impl ProjectSession {
    pub fn launch_mappings(&self) -> impl Iterator<Item = (LaunchTarget, LaunchMapping)> + '_ {
        let manifest = self.document().manifest();
        let count = scene_count(manifest).unwrap_or_default();
        self.document()
            .midi_map_rows()
            .iter()
            .filter_map(move |row| {
                if !global(row) {
                    return None;
                }
                let scene = row_index(row, "ParamIndex")?;
                if scene >= count {
                    return None;
                }
                let target = match row["Kind"].as_i64()? {
                    SLOT => {
                        let index = row_index(row, "TrackIndex")?;
                        let node = manifest["tracks"].get(index)?;
                        launchable_track(node).then_some(())?;
                        LaunchTarget::Slot {
                            track: self.track_id(index)?,
                            scene,
                        }
                    }
                    SCENE => LaunchTarget::Scene(scene),
                    _ => return None,
                };
                Some((target, LaunchMapping::read(row)?))
            })
    }
}

pub(crate) fn edit(
    candidate: &mut Candidate<'_>,
    target: LaunchTarget,
    mapping: Option<LaunchMapping>,
) -> Result<(), SessionError> {
    let (kind, track, scene) = match target {
        LaunchTarget::Slot { track, scene } => {
            let index = candidate.track_index(track)?;
            if !launchable_track(&candidate.manifest["tracks"][index]) {
                return Err(SessionError::InvalidEdit(
                    "track has no Session launch buttons",
                ));
            }
            (SLOT, Some(index), scene)
        }
        LaunchTarget::Scene(scene) => (SCENE, None, scene),
    };
    if scene >= scene_count(&candidate.manifest)? {
        return Err(SessionError::InvalidEdit(
            "Session launch row no longer exists",
        ));
    }
    if mapping.is_some_and(|mapping| !mapping.valid()) {
        return Err(SessionError::InvalidEdit("invalid Session launch mapping"));
    }
    let matches_target = |row: &Value| {
        global(row)
            && row["Kind"].as_i64() == Some(kind)
            && row_index(row, "ParamIndex") == Some(scene)
            && (kind == SCENE || row_index(row, "TrackIndex") == track)
    };
    let rows = editable(candidate.document.to_mut())?;
    let Some(mapping) = mapping else {
        rows.retain(|row| !matches_target(row));
        return Ok(());
    };
    let (source_kind, channel, number) = mapping.wire_source();
    let updated = json!({
        "Kind": kind,
        "TrackIndex": track.map_or(-1, |index| index as i64),
        "DeviceIndex": -1,
        "ParamIndex": scene,
        "SourceKind": source_kind,
        "Channel": channel,
        "Number": number,
        "RangeMin": mapping.min,
        "RangeMax": mapping.max,
        "Invert": mapping.invert,
    });
    if let Some(existing) = rows.iter_mut().find(|r| matches_target(r)) {
        existing
            .as_object_mut()
            .unwrap()
            .extend(updated.as_object().unwrap().clone());
    } else {
        rows.push(updated);
    }
    Ok(())
}

// Scoped mappings belong to the phone controls for that track.
pub(crate) fn global(row: &Value) -> bool {
    row.get("ScopeTrackIndex")
        .is_none_or(|scope| scope.as_i64() == Some(-1))
}

pub(crate) fn editable(document: &mut ProjectDocument) -> Result<&mut Vec<Value>, SessionError> {
    document.edit_midi_map().ok_or(SessionError::InvalidEdit(
        "cannot modify an unreadable or unverified MIDI map",
    ))
}

pub(crate) fn remap_tracks(
    document: &mut ProjectDocument,
    positions: &[Option<usize>],
    new_count: usize,
) -> Result<(), SessionError> {
    if document.midi_map_rows().is_empty() {
        return Ok(());
    }
    let rows = editable(document)?;
    for row in rows.iter() {
        for key in ndms_project::midi_track_fields(row).unwrap_or_default() {
            if row_index(row, key).is_some_and(|i| i >= positions.len() && i < new_count) {
                return Err(SessionError::InvalidEdit(
                    "track addition would claim a stale MIDI mapping",
                ));
            }
        }
    }
    rows.retain_mut(|row| {
        for key in ndms_project::midi_track_fields(row).unwrap_or_default() {
            let Some(old) = row_index(row, key) else {
                continue;
            };
            match positions.get(old) {
                Some(Some(index)) => row[key] = json!(index),
                Some(None) => return false,
                None => (),
            }
        }
        true
    });
    Ok(())
}

pub(crate) fn row_index(row: &Value, field: &str) -> Option<usize> {
    usize::try_from(row[field].as_u64()?).ok()
}

pub(crate) fn launchable_track(track: &Value) -> bool {
    matches!(track["type"].as_u64().unwrap_or_default(), 0 | 1 | 3)
}
