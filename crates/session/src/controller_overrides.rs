// SPDX-License-Identifier: AGPL-3.0-only
// ControllerOverrides.cs and MidiLearn.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashSet;

use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ProjectSession, SessionError, TrackId, edit::Candidate};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum ControllerTarget {
    Gain(TrackId),
    Pan(TrackId),
    Mute(TrackId),
    Solo(TrackId),
    Cue(TrackId),
    Arm(TrackId),
    Select(TrackId),
    Send(TrackId, u8),
    CueLevel,
    Master,
    Play,
    Stop,
    Record,
    Loop,
    Rewind,
    Forward,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ControllerOverride {
    Reset,
    Unbind,
    Pin {
        profile: String,
        control: String,
        label: String,
    },
}

impl ControllerTarget {
    pub(crate) fn address(self) -> (i64, Option<TrackId>) {
        match self {
            Self::Gain(t) => (3, Some(t)),
            Self::Pan(t) => (4, Some(t)),
            Self::Mute(t) => (5, Some(t)),
            Self::Solo(t) => (6, Some(t)),
            Self::Master => (7, None),
            Self::Play => (8, None),
            Self::Stop => (9, None),
            Self::Record => (10, None),
            Self::Cue(t) => (15, Some(t)),
            Self::CueLevel => (16, None),
            Self::Loop => (17, None),
            Self::Rewind => (18, None),
            Self::Forward => (19, None),
            Self::Arm(t) => (20, Some(t)),
            Self::Select(t) => (21, Some(t)),
            Self::Send(t, _) => (22, Some(t)),
        }
    }

    pub(crate) fn resolve(kind: i64, index: i64, song: &ProjectSession) -> Option<Self> {
        let track = || song.track_id(usize::try_from(index).ok()?);
        Some(match kind {
            3 => Self::Gain(track()?),
            4 => Self::Pan(track()?),
            5 => Self::Mute(track()?),
            6 => Self::Solo(track()?),
            15 => Self::Cue(track()?),
            20 => Self::Arm(track()?),
            21 => Self::Select(track()?),
            _ if index != -1 => return None,
            7 => Self::Master,
            8 => Self::Play,
            9 => Self::Stop,
            10 => Self::Record,
            16 => Self::CueLevel,
            17 => Self::Loop,
            18 => Self::Rewind,
            19 => Self::Forward,
            _ => return None,
        })
    }
}

fn address(target: &Value) -> Option<(i64, i64, i64)> {
    let kind = target["kind"].as_i64()?;
    let param = target.get("param").map_or(Some(-1), Value::as_i64)?;
    if !matches!((kind, param), (22, 0..=3) | (_, -1)) {
        return None;
    }
    for field in ["device", "sub"] {
        if target.get(field).is_some_and(|v| v != -1) {
            return None;
        }
    }
    Some((
        kind,
        target.get("track").map_or(Some(-1), Value::as_i64)?,
        param,
    ))
}

impl ProjectSession {
    pub fn controller_overrides(&self) -> Vec<(ControllerTarget, ControllerOverride)> {
        let Some(file) = self.document().controller_overrides() else {
            return vec![];
        };
        let resolve = |v: &Value| {
            let (kind, index, param) = address(v)?;
            if kind == 22 {
                return Some(ControllerTarget::Send(
                    self.track_id(usize::try_from(index).ok()?)?,
                    u8::try_from(param).ok()?,
                ));
            }
            if index == -1 && file["global"] != true {
                return None;
            }
            ControllerTarget::resolve(kind, index, self)
        };
        let mut targets = HashSet::new();
        let mut overrides = Vec::new();
        for row in file["unbind"].as_array().into_iter().flatten() {
            if let Some(t) = resolve(row)
                && targets.insert(t)
            {
                overrides.push((t, ControllerOverride::Unbind));
            }
        }
        let mut controls = HashSet::new();
        for row in file["pin"].as_array().into_iter().flatten() {
            if let (Some(t), Some(profile), Some(control)) = (
                resolve(&row["target"]),
                row["profile"].as_str(),
                row["control"].as_str(),
            ) && !profile.is_empty()
                && !control.is_empty()
                && !targets.contains(&t)
                && controls.insert((profile, control))
            {
                overrides.push((
                    t,
                    ControllerOverride::Pin {
                        profile: profile.into(),
                        control: control.into(),
                        label: row["label"].as_str().unwrap_or_default().into(),
                    },
                ));
            }
        }
        overrides
    }
}

pub(crate) fn edit(
    candidate: &mut Candidate<'_>,
    target: ControllerTarget,
    change: &ControllerOverride,
) -> Result<(), SessionError> {
    let (kind, track) = target.address();
    let param = match target {
        ControllerTarget::Send(_, bus @ 0..=3) => i64::from(bus),
        ControllerTarget::Send(..) => return Err(SessionError::InvalidEdit("invalid send bus")),
        _ => -1,
    };
    let index = track
        .map(|id| candidate.track_index(id))
        .transpose()?
        .map_or(-1, |i| i as i64);
    let document = candidate.document.to_mut();
    let file = document
        .edit_controller_overrides()
        .ok_or(SessionError::InvalidEdit(
            "cannot edit unreadable controller overrides",
        ))?;
    let matches = |t: &Value| address(t) == Some((kind, index, param));
    if file["global"] != true {
        // A project without its own copy does not activate stale track-free rows.
        for key in ["pin", "unbind"] {
            if let Some(rows) = file.get_mut(key).and_then(Value::as_array_mut) {
                rows.retain(|r| {
                    let target = if key == "pin" { &r["target"] } else { r };
                    !matches!(address(target), Some((7..=10 | 16..=19, -1, -1)))
                });
            }
        }
        file["global"] = json!(true);
    }
    let dto = json!({"kind":kind,"track":index,"param":param,"device":-1,"sub":-1});
    let fields = file.as_object_mut().unwrap();
    let unbinds = fields
        .entry("unbind")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    let mut kept = false;
    unbinds.retain(|row| {
        if !matches(row) {
            return true;
        }
        if !kept && *change == ControllerOverride::Unbind {
            kept = true;
            return true;
        }
        false
    });
    if !kept && *change == ControllerOverride::Unbind {
        unbinds.push(dto.clone());
    }
    let pins = fields
        .entry("pin")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    if let ControllerOverride::Pin {
        profile,
        control,
        label,
    } = change
    {
        if profile.is_empty() || control.is_empty() {
            return Err(SessionError::InvalidEdit("missing controller or message"));
        }
        let mut replaced = false;
        pins.retain_mut(|p| {
            if p["profile"] == *profile && p["control"] == *control {
                if replaced {
                    return false;
                }
                replaced = true;
                p["label"] = json!(label);
                p["target"]
                    .as_object_mut()
                    .unwrap()
                    .extend(dto.as_object().unwrap().clone());
                return true;
            }
            !matches(&p["target"])
        });
        if !replaced {
            pins.push(json!({"profile":profile,"control":control,"label":label,"target":dto}));
        }
    } else {
        pins.retain(|p| !matches(&p["target"]));
    }
    // An explicit empty global copy overrides the workstation defaults, including on undo.
    if track.is_some() || *change != ControllerOverride::Reset {
        document.prune_empty_controller_overrides();
    }
    Ok(())
}

pub(crate) fn remap_tracks(
    document: &mut ProjectDocument,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    if document.controller_overrides().is_none() {
        return Ok(());
    }
    let file = document
        .edit_controller_overrides()
        .ok_or(SessionError::InvalidEdit(
            "cannot remap controller overrides",
        ))?;
    let mut removed = false;
    for key in ["pin", "unbind"] {
        if let Some(rows) = file.get_mut(key).and_then(Value::as_array_mut) {
            rows.retain_mut(|row| {
                let target = if key == "pin" {
                    &mut row["target"]
                } else {
                    row
                };
                let Some(old) = target["track"].as_u64() else {
                    return true;
                };
                let Some(Some(new)) = positions.get(old as usize) else {
                    removed = true;
                    return false;
                };
                target["track"] = json!(new);
                true
            });
        }
    }
    if removed {
        document.prune_empty_controller_overrides();
    }
    Ok(())
}
