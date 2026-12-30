// SPDX-License-Identifier: AGPL-3.0-only
// Tool names and wire shapes adapted from Nota DAW PresetTools.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use ndms_session::preset::{
    self, CustomPreset, PresetPatch, PresetTarget, RackPreset, browser_factory_catalog,
    read_address, valid_preset_name as valid_name,
};
use ndms_session::{
    Command, DeviceKind, PluginId, PreparedFactoryMosaicPreset, ProjectSession, Stamp, TrackId,
    TrackKind,
};
use serde_json::{Value, json};

use crate::{plugin_tools::PluginPublication, tools};

const UNKNOWN: &str = "Unknown factory preset.";
const UNKNOWN_USER: &str = "Unknown approved preset reference.";
const UNAPPROVED_PLUGIN: &str =
    "The owner has not shared this plug-in for inserting and restoring its saved state.";
pub const USER_PRESET_LIMIT: usize = 512;

pub(crate) fn factory_listing() -> Value {
    json!(
        browser_factory_catalog()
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
    let state = preset::state(session, track, kind, index);
    Ok(json!(state.sanitized()))
}

pub(crate) fn apply_factory(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    mosaic: Option<PreparedFactoryMosaicPreset>,
) -> Result<Value, String> {
    let id = args["id"]
        .as_str()
        .filter(|id| id.len() <= 128)
        .ok_or(UNKNOWN)?;
    let Some(preset) = browser_factory_catalog().find(|preset| preset.id == id) else {
        return Ok(json!(UNKNOWN));
    };
    let in_place = name == "apply_factory_preset_in_place";
    let patch = preset.patch(in_place).ok_or(UNKNOWN)?;
    let (target, tag) = if in_place {
        let track = tools::track_id(args)?;
        if !has_devices(session, track) {
            return Ok(json!("Track not found."));
        }
        let (surface, index) = read_address(device_index(args)?, preset.kind == DeviceKind::Midi);
        if surface != preset.kind {
            return Ok(json!("Preset needs a matching built-in device."));
        }
        (
            PresetTarget::InPlace { track, index },
            Some((preset.id.clone(), preset.name().into())),
        )
    } else {
        let Some(target) = append_target(preset.kind, args, session) else {
            return Ok(json!("Select a track first."));
        };
        (target, None)
    };
    let Some(mosaic) = mosaic else {
        let command = Command::ApplyDevicePreset { target, patch, tag };
        return Ok(apply(session, stamp, command));
    };
    let mut commands = Vec::new();
    let (track, index) = match target {
        PresetTarget::InPlace { track, index } => {
            if !preset::capture_target(session, track, patch.kind, index)
                .is_ok_and(|(kind, _)| kind == patch.builtin_kind)
            {
                return Ok(json!("Preset needs a matching built-in device."));
            }
            (track, index)
        }
        _ => {
            let reservation = session.reserve_track();
            commands.push(Command::CreateReservedTrack {
                reservation,
                kind: TrackKind::Instrument,
                name: patch.instrument_track_name().ok_or(UNKNOWN)?.into(),
            });
            commands.push(Command::InsertDevice {
                track: reservation.id(),
                kind: DeviceKind::Instrument,
                builtin_kind: patch.builtin_kind,
                index: 0,
            });
            (reservation.id(), 0)
        }
    };
    commands.push(Command::LoadFactoryMosaicPreset {
        track,
        chain: None,
        preset: mosaic,
    });
    commands.push(Command::ApplyDevicePreset {
        target: PresetTarget::InPlace { track, index },
        patch,
        tag,
    });
    Ok(apply_all(session, stamp, &commands))
}

fn apply(session: &mut ProjectSession, stamp: Stamp, command: Command) -> Value {
    apply_all(session, stamp, &[command])
}

fn apply_all(session: &mut ProjectSession, stamp: Stamp, commands: &[Command]) -> Value {
    match session.apply(stamp, commands) {
        Ok(_) => json!(""),
        Err(error) => json!(tools::session_error(error)),
    }
}

fn has_devices(session: &ProjectSession, track: TrackId) -> bool {
    track == TrackId::MASTER || session.track_index(track).is_some()
}

/// Any id of an existing track or the Master, as TrackCollection.FindById takes (54-58).
/// The Master is masterTrackId, which is 1000000 in Nota (Types.h:10) and passes the check for a
/// positive id (PresetStore.cs:19). Here it is 0.
fn append_target(kind: DeviceKind, args: &Value, session: &ProjectSession) -> Option<PresetTarget> {
    if kind == DeviceKind::Instrument {
        return Some(PresetTarget::NewTrack);
    }
    serde_json::from_value(args["targetTrackId"].clone())
        .ok()
        .filter(|&track| has_devices(session, track))
        .map(PresetTarget::Append)
}

fn device_index(args: &Value) -> Result<i32, String> {
    args["deviceIndex"]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| "Invalid deviceIndex".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct UserPreset {
    display_name: String,
    sound: Sound,
}

#[derive(Clone, Debug, PartialEq)]
enum Sound {
    Controls(PresetPatch),
    /// Controls with samples, tables, patterns, a program or band text.
    Data(PresetPatch),
    Rack(Rack),
    /// Applying one never approves its script.
    Custom(DeviceKind, Arc<CustomPreset>),
    Plugin(Plugin),
}

#[derive(Clone, Debug, PartialEq)]
struct Plugin {
    kind: DeviceKind,
    id: PluginId,
    state: Arc<[u8]>,
}

#[derive(Clone, Debug)]
struct Rack {
    kind: DeviceKind,
    builtin_kind: i32,
    preset: Arc<RackPreset>,
}

impl PartialEq for Rack {
    fn eq(&self, other: &Self) -> bool {
        // The desktop compares the catalog every frame. A shared rack needs no byte comparison.
        (self.kind, self.builtin_kind) == (other.kind, other.builtin_kind)
            && (Arc::ptr_eq(&self.preset, &other.preset) || self.preset == other.preset)
    }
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
            sound: Sound::Controls(PresetPatch::from_values(kind, builtin_kind, values)?),
        })
    }

    pub fn with_data(display_name: String, patch: PresetPatch) -> Option<Self> {
        valid_name(&display_name).then_some(Self {
            display_name,
            sound: Sound::Data(patch),
        })
    }

    pub fn custom(
        display_name: String,
        kind: DeviceKind,
        preset: Arc<CustomPreset>,
    ) -> Option<Self> {
        valid_name(&display_name).then_some(Self {
            display_name,
            sound: Sound::Custom(kind, preset),
        })
    }

    pub fn rack(
        display_name: String,
        kind: DeviceKind,
        builtin_kind: i32,
        preset: Arc<RackPreset>,
    ) -> Option<Self> {
        preset::rack_preset_label(kind, builtin_kind)?;
        valid_name(&display_name).then_some(Self {
            display_name,
            sound: Sound::Rack(Rack {
                kind,
                builtin_kind,
                preset,
            }),
        })
    }

    pub fn plugin(
        display_name: String,
        kind: DeviceKind,
        id: PluginId,
        state: Arc<[u8]>,
    ) -> Option<Self> {
        (valid_name(&display_name)
            && kind != DeviceKind::Midi
            && id.supports_role(kind == DeviceKind::Instrument))
        .then_some(Self {
            display_name,
            sound: Sound::Plugin(Plugin { kind, id, state }),
        })
    }

    fn controls(&self) -> Option<&PresetPatch> {
        match &self.sound {
            Sound::Controls(patch) => Some(patch),
            _ => None,
        }
    }

    fn kind(&self) -> DeviceKind {
        match &self.sound {
            Sound::Controls(patch) | Sound::Data(patch) => patch.kind,
            Sound::Custom(kind, _) => *kind,
            Sound::Rack(rack) => rack.kind,
            Sound::Plugin(plugin) => plugin.kind,
        }
    }

    fn wire_type(&self) -> &'static str {
        match (&self.sound, self.kind()) {
            (Sound::Plugin(_), DeviceKind::Instrument) => "plugin-instrument",
            (Sound::Plugin(_), _) => "plugin-effect",
            (_, DeviceKind::Instrument) => "builtin-instrument",
            (_, DeviceKind::Audio) => "builtin-effect",
            (_, DeviceKind::Midi) => "builtin-midi-effect",
        }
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
        self.list(|_| true)
    }

    pub(crate) fn script_listing(&self) -> Value {
        self.list(|preset| preset.controls().is_some())
    }

    fn list(&self, include: impl Fn(&UserPreset) -> bool) -> Value {
        json!(
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, preset)| include(preset))
                .map(|(index, preset)| json!({
                    "path": self.reference(index),
                    "displayName": preset.display_name,
                    "type": preset.wire_type(),
                }))
                .collect::<Vec<_>>()
        )
    }

    fn reference(&self, index: usize) -> String {
        format!("preset-{}-{index}", self.generation)
    }

    pub(crate) fn script_patches(&self) -> std::collections::BTreeMap<String, PresetPatch> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, preset)| Some((self.reference(index), preset.controls()?.clone())))
            .collect()
    }

    pub(crate) fn patch(&self, path: &str) -> Option<&PresetPatch> {
        self.resolve(path)?.controls()
    }

    fn resolve(&self, path: &str) -> Option<&UserPreset> {
        let (_, index) = path.strip_prefix("preset-")?.split_once('-')?;
        let index = index.parse::<usize>().ok()?;
        let preset = self.entries.get(index)?;
        (path == self.reference(index)).then_some(preset)
    }

    pub fn apply(
        &self,
        args: &Value,
        session: &mut ProjectSession,
        stamp: Stamp,
        plugins: Option<&PluginPublication>,
    ) -> Value {
        let Some(preset) = args["path"].as_str().and_then(|path| self.resolve(path)) else {
            return json!(UNKNOWN_USER);
        };
        let Some(target) = append_target(preset.kind(), args, session) else {
            return json!("Select a track first.");
        };
        let command = match &preset.sound {
            Sound::Controls(patch) | Sound::Data(patch) => Command::ApplyDevicePreset {
                target,
                patch: patch.clone(),
                tag: None,
            },
            Sound::Rack(rack) => Command::ApplyRackPreset {
                target,
                kind: rack.kind,
                builtin_kind: rack.builtin_kind,
                preset: rack.preset.clone(),
            },
            Sound::Custom(kind, preset) => Command::ApplyCustomPreset {
                target,
                kind: *kind,
                preset: preset.clone(),
            },
            Sound::Plugin(plugin) => {
                let instrument = plugin.kind == DeviceKind::Instrument;
                let Some(name) = plugins.and_then(|shared| {
                    shared.preset_plugin(plugin.id, instrument, stamp.generation)
                }) else {
                    return json!(UNAPPROVED_PLUGIN);
                };
                let mut commands = vec![];
                let (track, index) = if let PresetTarget::Append(track) = target {
                    let manifest = session.document().manifest();
                    let owner = if track == TrackId::MASTER {
                        &manifest["master"]
                    } else if let Some(at) = session.track_index(track) {
                        &manifest["tracks"][at]
                    } else {
                        return json!("Select a track first.");
                    };
                    (track, Some(owner["devices"].as_array().map_or(0, Vec::len)))
                } else {
                    let reservation = session.reserve_track();
                    commands.push(Command::CreateReservedTrack {
                        reservation,
                        kind: TrackKind::Instrument,
                        name: name.to_owned(),
                    });
                    (reservation.id(), None)
                };
                commands.push(Command::ApplyHostedPreset {
                    track,
                    index,
                    existing: None,
                    plugin_id: plugin.id,
                    plugin_name: name.to_owned(),
                    preset_name: preset.display_name.clone(),
                    bytes: plugin.state.to_vec(),
                });
                return apply_all(session, stamp, &commands);
            }
        };
        apply(session, stamp, command)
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
