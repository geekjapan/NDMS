// SPDX-License-Identifier: AGPL-3.0-only
// Tool names and wire shapes adapted from Nota DAW PresetTools.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use ndms_session::preset::{self, PresetPatch, PresetTarget};
use ndms_session::{Command, DeviceKind, ProjectSession, Stamp, TrackId};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::tools;

const UNKNOWN: &str = "Unknown factory preset.";
pub const USER_PRESET_LIMIT: usize = 512;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FactoryPreset {
    id: String,
    category: String,
    kind: DeviceKind,
    builtin_kind: i32,
    named_params: BTreeMap<String, f32>,
}

impl FactoryPreset {
    fn name(&self) -> &str {
        self.id.split_once('/').expect("factory preset group").1
    }

    fn patch(&self, reset: bool) -> Option<PresetPatch> {
        PresetPatch::factory(self.kind, self.builtin_kind, &self.named_params, reset)
    }
}

fn factory() -> &'static [FactoryPreset] {
    static PRESETS: OnceLock<Vec<FactoryPreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        include_str!("presets/factory.jsonl")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                serde_json::from_str::<FactoryPreset>(line).expect("compiled factory preset")
            })
            .filter(|preset| preset.patch(false).is_some())
            .collect()
    })
}

pub(crate) fn factory_listing() -> Value {
    json!(
        factory()
            .iter()
            .map(|preset| json!({
                "id": preset.id,
                "displayName": preset.name(),
                "isInstrument": preset.kind == DeviceKind::Instrument,
                "builtinKind": preset.builtin_kind,
                "isMidiEffect": preset.kind == DeviceKind::Midi,
                "category": preset.category,
            }))
            .collect::<Vec<_>>()
    )
}

pub(crate) fn read(args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let track = tools::track_id(args)?;
    let (kind, index) = read_address(device_index(args)?, args["midiEffect"] == true);
    let mut state = preset::state(session, track, kind, index);
    if !valid_name(&state.id) && !factory().iter().any(|preset| preset.id == state.id) {
        state.id.clear();
    }
    if !valid_name(&state.name) {
        state.name.clear();
    }
    Ok(json!(state))
}

pub(crate) fn apply_factory(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let id = args["id"]
        .as_str()
        .filter(|id| id.len() <= 128)
        .ok_or(UNKNOWN)?;
    let Some(preset) = factory().iter().find(|preset| preset.id == id) else {
        return Ok(json!(UNKNOWN));
    };
    let in_place = name == "apply_factory_preset_in_place";
    let patch = preset.patch(in_place).ok_or(UNKNOWN)?;
    let (target, tag) = if in_place {
        let track = tools::track_id(args)?;
        let (surface, index) = read_address(device_index(args)?, preset.kind == DeviceKind::Midi);
        if surface != preset.kind {
            return Ok(json!("Preset needs a matching built-in device."));
        }
        (
            PresetTarget::InPlace { track, index },
            Some((preset.id.clone(), preset.name().into())),
        )
    } else {
        let Some(target) = append_target(preset.kind, args) else {
            return Ok(json!("Select a track first."));
        };
        (target, None)
    };
    Ok(apply(session, stamp, target, patch, tag))
}

fn apply(
    session: &mut ProjectSession,
    stamp: Stamp,
    target: PresetTarget,
    patch: PresetPatch,
    tag: Option<(String, String)>,
) -> Value {
    match session.apply(stamp, &[Command::ApplyDevicePreset { target, patch, tag }]) {
        Ok(_) => json!(""),
        Err(error) => json!(tools::session_error(error)),
    }
}

fn append_target(kind: DeviceKind, args: &Value) -> Option<PresetTarget> {
    if kind == DeviceKind::Instrument {
        Some(PresetTarget::NewTrack)
    } else {
        serde_json::from_value(args["targetTrackId"].clone())
            .ok()
            .map(PresetTarget::Append)
    }
}

fn device_index(args: &Value) -> Result<i32, String> {
    args["deviceIndex"]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| "Invalid deviceIndex".into())
}

fn read_address(index: i32, midi: bool) -> (DeviceKind, usize) {
    if index < 0 {
        (DeviceKind::Instrument, 0)
    } else if midi {
        (DeviceKind::Midi, index as usize)
    } else {
        (DeviceKind::Audio, index as usize)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserPreset {
    display_name: String,
    patch: PresetPatch,
}

impl UserPreset {
    pub fn new(
        display_name: String,
        kind: DeviceKind,
        builtin_kind: i32,
        values: &[f64],
    ) -> Option<Self> {
        valid_name(&display_name).then_some(())?;
        Some(Self {
            display_name,
            patch: PresetPatch::from_values(kind, builtin_kind, values)?,
        })
    }
}

pub(crate) struct UserPresets {
    generation: u64,
    entries: Vec<UserPreset>,
}

impl UserPresets {
    pub fn new(entries: &[UserPreset]) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            generation: NEXT.fetch_add(1, Ordering::Relaxed),
            entries: entries.iter().take(USER_PRESET_LIMIT).cloned().collect(),
        }
    }

    pub fn matches(&self, entries: &[UserPreset]) -> bool {
        self.entries == entries[..entries.len().min(USER_PRESET_LIMIT)]
    }

    pub fn listing(&self) -> Value {
        json!(
            self.entries
                .iter()
                .enumerate()
                .map(|(index, preset)| json!({
                    "path": format!("preset-{}-{index}", self.generation),
                    "displayName": preset.display_name,
                    "type": match preset.patch.kind {
                        DeviceKind::Instrument => "builtin-instrument",
                        DeviceKind::Audio => "builtin-effect",
                        DeviceKind::Midi => "builtin-midi-effect",
                    },
                }))
                .collect::<Vec<_>>()
        )
    }

    pub fn apply(&self, args: &Value, session: &mut ProjectSession, stamp: Stamp) -> Value {
        let Some(index) = args["path"]
            .as_str()
            .and_then(|path| path.strip_prefix("preset-"))
            .and_then(|path| path.split_once('-'))
            .filter(|(generation, _)| generation.parse::<u64>().ok() == Some(self.generation))
            .and_then(|(_, index)| index.parse::<usize>().ok())
        else {
            return json!("Unknown approved preset reference.");
        };
        let Some(preset) = self.entries.get(index) else {
            return json!("Unknown approved preset reference.");
        };
        let Some(target) = append_target(preset.patch.kind, args) else {
            return json!("Select a track first.");
        };
        apply(session, stamp, target, preset.patch.clone(), None)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PresetSave {
    pub track: TrackId,
    pub kind: DeviceKind,
    pub index: usize,
    pub display_name: String,
}

impl PresetSave {
    pub(crate) fn parse(args: &Value) -> Result<Self, String> {
        let track = tools::track_id(args)?;
        let index = device_index(args)?;
        let (kind, index) = if index <= -1000 {
            (DeviceKind::Midi, (-1000 - index) as usize)
        } else {
            read_address(index, false)
        };
        let display_name = args["displayName"]
            .as_str()
            .map(str::trim)
            .filter(|name| valid_name(name))
            .ok_or("Invalid preset displayName")?
            .to_owned();
        Ok(Self {
            track,
            kind,
            index,
            display_name,
        })
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 120
        && !name.starts_with('.')
        && !name.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

impl crate::HostRequest {
    pub fn commit_preset_save(
        self,
        stamp: Stamp,
        capture_and_save: impl FnOnce(&PresetSave) -> Result<bool, crate::HostRequestError>,
    ) {
        use crate::{HostAction, HostRequestError, protocol};
        if stamp != self.expected_stamp() || self.is_cancelled() {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let HostAction::SavePreset(action) = self.action() else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        let result = capture_and_save(action)
            .map(Value::Bool)
            .map_err(|error| error.message().to_owned());
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, result, Some(stamp)));
    }
}
