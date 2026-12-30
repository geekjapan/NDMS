// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 bundle and custom-state conventions.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::fs::File;
use std::io::Read;

use ndms_custom::{Kind, Parameter, ProgramDigest, SavedState, inspect_bytes};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object};
use crate::{Command, DeviceId, DeviceKind, SessionError, TrackId, device, device_patch};

pub(crate) const SCRIPT_LIMIT: usize = 256 * 1024;
pub(crate) const STATE_LIMIT: usize = 1024;
const SLOT_MARKER: &str = "\n// nota:automation-slots ";

mod sample;
pub(crate) use sample::sample_bytes;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptAssetKind {
    Script,
    Tool,
    ToolPatch,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAsset {
    pub id: String,
    pub kind: ScriptAssetKind,
    pub name: String,
    pub source: String,
    pub version: u32,
    pub enabled: bool,
    pub author: Option<String>,
    pub description: Option<String>,
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    match command {
        Command::InsertCustomDevice {
            track,
            kind,
            index,
            source,
            samples,
        } => {
            let builtin = match kind {
                DeviceKind::Audio => 28,
                DeviceKind::Midi => 7,
                DeviceKind::Instrument => 20,
            };
            if *track == Some(TrackId::MASTER) {
                if *kind != DeviceKind::Audio || !samples.is_empty() {
                    return Err(SessionError::InvalidEdit(
                        "the Master takes only audio effects",
                    ));
                }
                return insert_master_effect(edit, builtin, *index, source);
            }
            let track = if let Some(track) = track {
                let track = edit.track_index(*track)?;
                let frozen = &edit.manifest["tracks"][track]["frozenState"];
                if !frozen.is_null() && frozen != "" {
                    return Err(SessionError::InvalidEdit("select an unfrozen track"));
                }
                device::insert(edit, track, *kind, builtin, *index)?;
                track
            } else if *kind == DeviceKind::Instrument && *index == 0 {
                crate::track_authoring::instrument(edit, builtin as u32, None)?;
                edit.ids.0.len() - 1
            } else {
                return Err(SessionError::InvalidEdit(
                    "select a track to insert a custom effect",
                ));
            };
            let device = edit.ids.0[track].devices(*kind)[*index];
            set_device_source(edit, device, source)?;
            sample::set_local(edit, device, samples)
        }
        Command::SetCustomDeviceSamples { device, samples } => {
            sample::set_local(edit, *device, samples)
        }
        Command::SetCustomDeviceSource { device, source } => {
            set_device_source(edit, *device, source)
        }
        Command::SetCustomDeviceParameter {
            device,
            parameter_id,
            normalized,
        } => set_device_parameter(edit, *device, *parameter_id, *normalized),
        Command::PutScript { asset } => put_script(edit, asset),
        Command::RemoveScript { id } => remove_script(edit, id),
        Command::SetCustomDeviceSample { device, slot, wav } => {
            sample::set(edit, *device, *slot, wav.as_deref())
        }
        _ => unreachable!(),
    }
}

/// A Custom effect goes on the Master with its source, which still needs an approval.
fn insert_master_effect(
    edit: &mut Candidate<'_>,
    builtin: i32,
    index: usize,
    source: &str,
) -> Result<(), SessionError> {
    let state = author_source(edit, Kind::Audio, source, None, &Value::Null)?;
    let (staged, state) = edit.document.with_plugin_state(&state.to_bytes())?;
    edit.document = std::borrow::Cow::Owned(staged);
    let mut row = device::effect_row(DeviceKind::Audio, builtin)?;
    let fields = object(&mut row, "custom device")?;
    fields.insert("state".into(), json!(state));
    fields.remove("params");
    device::append_master(edit, row)?;
    device::apply(edit, &Command::PlaceMasterEffect { index })
}

fn put_script(edit: &mut Candidate<'_>, asset: &ScriptAsset) -> Result<(), SessionError> {
    let name = asset.name.trim();
    if name.is_empty() || name.encode_utf16().count() > 48 || asset.name.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "script name must contain 1 to 48 characters",
        ));
    }
    if asset.version == 0 || asset.version > i32::MAX as u32 {
        return Err(SessionError::InvalidEdit(
            "script version must be a positive 32-bit integer",
        ));
    }
    let (kind, extension) = match asset.kind {
        ScriptAssetKind::Script => ("script", "js"),
        ScriptAssetKind::Tool => ("tool", "js"),
        ScriptAssetKind::ToolPatch => ("toolPatch", "patch.json"),
    };
    if asset.source.len() > SCRIPT_LIMIT || asset.source.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "script source is too large or contains NUL",
        ));
    }
    if asset.kind == ScriptAssetKind::ToolPatch
        && !serde_json::from_str::<Value>(&asset.source).is_ok_and(|value| value.is_object())
    {
        return Err(SessionError::InvalidEdit(
            "tool patch source must be a JSON object",
        ));
    }
    let reference = format!("scripting/{}.{extension}", asset.id);
    let staged = edit
        .document
        .with_script_sidecar(&reference, asset.source.as_bytes())?;
    let normalized = asset.source.replace("\r\n", "\n").replace('\r', "\n");
    let digest = ProgramDigest::of(normalized.as_bytes()).to_string();
    let rows = script_rows(&mut edit.manifest, "items")?;
    let position = unique_row(rows, "id", &asset.id)?;
    let new_row = json!({
        "id": asset.id, "kind": kind, "name": name, "file": reference,
        "fingerprint": digest, "version": asset.version, "enabled": asset.enabled,
        "author": asset.author, "description": asset.description,
    });
    let previous = if let Some(index) = position {
        let row = object(&mut rows[index], "script item")?;
        let previous = row.get("file").and_then(Value::as_str).map(str::to_owned);
        row.extend(
            new_row
                .as_object()
                .expect("script item is an object")
                .clone(),
        );
        previous.filter(|value| *value != reference)
    } else {
        rows.push(new_row);
        None
    };
    edit.document = std::borrow::Cow::Owned(if let Some(previous) = previous {
        staged.without_staged_script_sidecar(&previous)
    } else {
        staged
    });
    Ok(())
}

fn remove_script(edit: &mut Candidate<'_>, id: &str) -> Result<(), SessionError> {
    let rows = script_rows(&mut edit.manifest, "items")?;
    let index =
        unique_row(rows, "id", id)?.ok_or(SessionError::InvalidEdit("script ID is missing"))?;
    rows.remove(index);
    edit.document = std::borrow::Cow::Owned(edit.document.with_script_removal(id)?);
    Ok(())
}

pub(crate) fn custom_kind(kind: DeviceKind, row: &Value) -> Result<Kind, SessionError> {
    let error = SessionError::InvalidEdit("device is not a top-level custom device");
    if !row["pluginId"].is_null() {
        return Err(error);
    }
    match kind {
        DeviceKind::Audio if row["builtinKind"].as_i64() == Some(28) => Ok(Kind::Audio),
        DeviceKind::Midi if row["kind"].as_i64() == Some(7) => Ok(Kind::Midi),
        DeviceKind::Instrument if row["kind"].as_i64() == Some(20) => Ok(Kind::Instrument),
        _ => Err(error),
    }
}

fn set_device_source(
    edit: &mut Candidate<'_>,
    device: DeviceId,
    source: &str,
) -> Result<(), SessionError> {
    let pos = device::position(edit, device)?;
    let current_row = device::get(edit, pos);
    let kind = custom_kind(pos.kind, current_row)?;
    let old_state = state(&edit.document, current_row)?;
    let params = current_row["params"].clone();
    let state = author_source(edit, kind, source, old_state, &params)?;
    let (staged, state_path) = edit.document.with_plugin_state(&state.to_bytes())?;
    let row = object(device::get_mut(edit, pos)?, "custom device")?;
    row.insert("state".into(), json!(state_path));
    row.remove("params");
    row.remove("ndmsCustomInstance");
    row.remove("ndmsCustomProgram");
    row.remove("ndmsCustomDisabled");
    edit.document = std::borrow::Cow::Owned(staged);
    Ok(())
}

fn author_source(
    edit: &mut Candidate<'_>,
    kind: Kind,
    source: &str,
    old_state: Option<SavedState>,
    params: &Value,
) -> Result<SavedState, SessionError> {
    if source.len() > SCRIPT_LIMIT || source.contains('\0') || source.contains(SLOT_MARKER) {
        return Err(SessionError::InvalidEdit(
            "invalid custom source or reserved automation-slot marker",
        ));
    }
    let prior = if let Some(old_state) = &old_state {
        let previous = source_file(&edit.document, &edit.manifest, old_state)?;
        let (previous_source, slots) = split_slots(&previous)?;
        let (_, old_program) =
            device_patch::compile_saved(previous_source, &slots, old_state.source_fingerprint())?;
        if old_program.kind != kind {
            return Err(SessionError::InvalidEdit(
                "saved custom program differs from the device kind",
            ));
        }
        complete_slots(slots, &old_program.parameters)
    } else {
        Vec::new()
    };
    let program = inspect_bytes(&device_patch::compile(source, &prior)?)?;
    if program.kind != kind {
        return Err(SessionError::InvalidEdit(
            "custom program kind differs from the device kind",
        ));
    }

    device_patch::faceplate::validate(source, &program.parameters)?;
    let slots = complete_slots(prior, &program.parameters);
    let mut stored = source.to_owned();
    if !slots.is_empty() {
        stored.push_str(SLOT_MARKER);
        stored.push_str(
            &slots
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    let fingerprint = ProgramDigest::from_bytes(program.source_fingerprint).to_string();
    let reference = format!("custom/{fingerprint}.js");
    let values = program
        .parameters
        .iter()
        .map(|parameter| {
            let at = |slot: usize| {
                params
                    .get(slot)
                    .and_then(Value::as_f64)
                    .map(|value| value.clamp(0.0, 1.0) as f32)
            };
            let previous = old_state.as_ref().and_then(|state| {
                state
                    .values()
                    .iter()
                    .find(|(id, _)| *id == parameter.id)
                    .map(|(_, value)| *value)
            });
            let value = previous
                .and_then(|value| at(usize::from(parameter.slot)).or(Some(value)))
                .unwrap_or_else(|| parameter.normalized(parameter.default) as f32);
            (parameter.id, value)
        })
        .collect();
    let samples = (kind == Kind::Instrument).then(|| {
        old_state
            .as_ref()
            .and_then(SavedState::sample_fingerprints)
            .copied()
            .unwrap_or_default()
    });
    let state = SavedState::from_parts(program.source_fingerprint, values, samples)?;
    let staged = edit.document.with_custom_source(&fingerprint, &stored)?;
    let devices = script_rows(&mut edit.manifest, "devices")?;
    if let Some(index) = unique_row(devices, "fingerprint", &fingerprint)? {
        if devices[index]["file"] != reference {
            return Err(SessionError::InvalidEdit("conflicting custom source path"));
        }
    } else {
        devices.push(json!({"fingerprint":fingerprint,"file":reference}));
    }
    edit.document = std::borrow::Cow::Owned(staged);
    Ok(state)
}

pub(crate) fn rack_source(
    edit: &mut Candidate<'_>,
    child: &mut ndms_racks::Child,
    source: &str,
    expected: Option<[u8; 32]>,
) -> Result<bool, SessionError> {
    let bytes = custom_child_bytes(child)?;
    let old = if bytes.is_empty() {
        None
    } else {
        Some(SavedState::from_bytes(bytes)?)
    };
    if old.as_ref().map(|saved| *saved.source_fingerprint()) != expected
        || old
            .as_ref()
            .is_some_and(|saved| saved.sample_fingerprints().is_some())
    {
        return Err(SessionError::InvalidEdit(
            "the rack effect changed since the draft was opened",
        ));
    }
    let state = author_source(edit, Kind::Audio, source, old, &json!(child.params))?;
    let next = state.to_bytes();
    if bytes == next && child.params.is_empty() {
        return Ok(false);
    }
    child.payload = ndms_racks::Payload::Bytes(next);
    child.params.clear();
    Ok(true)
}

/// The knobs of a Custom effect in a rack, one bit for each slot. Zero when its source cannot be
/// read. Reading them approves and runs nothing.
pub fn custom_rack_slots(
    document: &ProjectDocument,
    manifest: &Value,
    child: &ndms_racks::Child,
) -> u64 {
    CustomControls::rack(document, manifest, child).map_or(0, |controls| {
        controls
            .parameters
            .iter()
            .filter(|parameter| parameter.slot < 64)
            .fold(0, |slots, parameter| slots | 1 << parameter.slot)
    })
}

fn custom_child_bytes(child: &ndms_racks::Child) -> Result<&[u8], SessionError> {
    child
        .payload
        .bytes()
        .filter(|bytes| {
            child.kind == 28 && child.plugin_id.is_empty() && bytes.len() <= STATE_LIMIT
        })
        .ok_or(SessionError::InvalidEdit(
            "expected a custom rack audio effect",
        ))
}

pub(crate) struct CustomControls {
    saved: SavedState,
    pub parameters: Vec<Parameter>,
}

impl CustomControls {
    pub fn read(
        document: &ProjectDocument,
        manifest: &Value,
        stage: DeviceKind,
        row: &Value,
    ) -> Result<Self, SessionError> {
        let kind = custom_kind(stage, row)?;
        let saved = state(document, row)?.ok_or(SessionError::InvalidEdit(
            "custom device has no authored source",
        ))?;
        Self::from_saved(document, manifest, kind, saved)
    }

    pub fn rack(
        document: &ProjectDocument,
        manifest: &Value,
        child: &ndms_racks::Child,
    ) -> Result<Self, SessionError> {
        let saved = SavedState::from_bytes(custom_child_bytes(child)?)?;
        if saved.sample_fingerprints().is_some() {
            return Err(SessionError::InvalidEdit(
                "unexpected custom effect sample slots",
            ));
        }
        Self::from_saved(document, manifest, Kind::Audio, saved)
    }

    fn from_saved(
        document: &ProjectDocument,
        manifest: &Value,
        kind: Kind,
        saved: SavedState,
    ) -> Result<Self, SessionError> {
        let source = source_file(document, manifest, &saved)?;
        let (source, slots) = split_slots(&source)?;
        let (_, program) = device_patch::compile_saved(source, &slots, saved.source_fingerprint())?;
        if program.kind != kind || program.source_fingerprint != *saved.source_fingerprint() {
            return Err(SessionError::InvalidEdit(
                "saved custom program differs from the device state",
            ));
        }
        Ok(Self {
            saved,
            parameters: program.parameters,
        })
    }

    pub fn rack_value(&self, child: &ndms_racks::Child, slot: u8) -> Result<f32, SessionError> {
        let parameter = self
            .parameters
            .iter()
            .find(|p| p.slot == slot)
            .ok_or(SessionError::InvalidEdit("unknown custom rack parameter"))?;
        Ok(child
            .params
            .get(slot as usize)
            .copied()
            .map_or_else(|| self.value(&Value::Null, parameter), |v| v.clamp(0., 1.)))
    }

    pub fn set_rack_value(
        &self,
        child: &mut ndms_racks::Child,
        slot: u8,
        value: f32,
    ) -> Result<bool, SessionError> {
        self.set_rack_values(child, &[(slot, value)])
    }

    pub fn set_rack_values(
        &self,
        child: &mut ndms_racks::Child,
        edits: &[(u8, f32)],
    ) -> Result<bool, SessionError> {
        let mut values = self.saved.values().to_vec();
        let mut changed = false;
        for &(slot, value) in edits {
            if !(0.0..=1.0).contains(&value) {
                return Err(SessionError::InvalidEdit(
                    "invalid normalized custom rack parameter",
                ));
            }
            changed |= self.rack_value(child, slot)? != value;
            let id = self.parameters.iter().find(|p| p.slot == slot).unwrap().id;
            if let Some((_, v)) = values.iter_mut().find(|(key, _)| *key == id) {
                *v = value;
            } else {
                values.push((id, value));
            }
        }
        if !changed {
            return Ok(false);
        }
        let next = SavedState::from_parts(*self.saved.source_fingerprint(), values, None)?;
        for &(slot, value) in edits {
            if let Some(param) = child.params.get_mut(slot as usize) {
                *param = value;
            }
        }
        child.payload = ndms_racks::Payload::Bytes(next.to_bytes());
        Ok(true)
    }

    pub fn knob(&self, slot: usize) -> Option<&Parameter> {
        self.parameters
            .iter()
            .find(|parameter| usize::from(parameter.slot) == slot)
    }

    pub fn value(&self, row: &Value, parameter: &Parameter) -> f32 {
        row["params"]
            .get(usize::from(parameter.slot))
            .and_then(Value::as_f64)
            .map(|value| value.clamp(0.0, 1.0) as f32)
            .or_else(|| {
                self.saved
                    .values()
                    .iter()
                    .find(|(id, _)| *id == parameter.id)
                    .map(|(_, value)| *value)
            })
            .unwrap_or_else(|| parameter.normalized(parameter.default) as f32)
    }
}

fn set_device_parameter(
    edit: &mut Candidate<'_>,
    device: DeviceId,
    id: u32,
    normalized: f32,
) -> Result<(), SessionError> {
    if !(0.0..=1.0).contains(&normalized) {
        return Err(SessionError::InvalidEdit(
            "custom parameter must be finite and normalized",
        ));
    }
    let pos = device::position(edit, device)?;
    set_parameter_at(edit, pos, id, normalized)
}

pub(crate) fn set_parameter_at(
    edit: &mut Candidate<'_>,
    pos: crate::identity::DevicePosition,
    id: u32,
    normalized: f32,
) -> Result<(), SessionError> {
    let current_row = device::get(edit, pos);
    let controls = CustomControls::read(&edit.document, &edit.manifest, pos.kind, current_row)?;
    let saved = &controls.saved;
    if !controls
        .parameters
        .iter()
        .any(|parameter| parameter.id == id)
    {
        return Err(SessionError::InvalidEdit(
            "custom parameter ID is not in this program",
        ));
    }
    let values = controls
        .parameters
        .iter()
        .map(|parameter| {
            let value = if parameter.id == id {
                normalized
            } else {
                controls.value(current_row, parameter)
            };
            (parameter.id, value)
        })
        .collect();
    let state = SavedState::from_parts(
        *saved.source_fingerprint(),
        values,
        saved.sample_fingerprints().copied(),
    )?;
    let (staged, reference) = edit.document.with_plugin_state(&state.to_bytes())?;
    let row = object(device::get_mut(edit, pos)?, "custom device")?;
    row.insert("state".into(), json!(reference));
    row.remove("params");
    edit.document = std::borrow::Cow::Owned(staged);
    Ok(())
}

fn complete_slots(mut slots: Vec<u32>, parameters: &[Parameter]) -> Vec<u32> {
    let mut by_slot: Vec<_> = parameters.iter().collect();
    by_slot.sort_by_key(|parameter| parameter.slot);
    for parameter in by_slot {
        if usize::from(parameter.slot) == slots.len() {
            slots.push(parameter.id);
        }
    }
    slots
}

pub(crate) fn split_slots(source: &str) -> Result<(&str, Vec<u32>), SessionError> {
    let Some((text, encoded)) = source.rsplit_once(SLOT_MARKER) else {
        return Ok((source, Vec::new()));
    };
    let slots = encoded
        .split(',')
        .map(|part| part.trim().parse::<u32>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| SessionError::InvalidEdit("invalid saved automation-slot marker"))?;
    Ok((text, slots))
}

pub(crate) fn state(
    document: &ProjectDocument,
    row: &Value,
) -> Result<Option<SavedState>, SessionError> {
    if row["state"].is_null() {
        return Ok(None);
    }
    let path = row["state"]
        .as_str()
        .ok_or(SessionError::MalformedField("custom device state"))?;
    Ok(Some(SavedState::from_bytes(&read(
        document,
        path,
        STATE_LIMIT,
    )?)?))
}

pub(crate) fn source_file(
    document: &ProjectDocument,
    manifest: &Value,
    state: &SavedState,
) -> Result<String, SessionError> {
    let digest = ProgramDigest::from_bytes(*state.source_fingerprint()).to_string();
    let expected = format!("custom/{digest}.js");
    let rows = manifest["scripting"]["devices"]
        .as_array()
        .ok_or(SessionError::MalformedField("custom sources"))?;
    let index = unique_row(rows, "fingerprint", &digest)?
        .ok_or(SessionError::InvalidEdit("custom source is missing"))?;
    let actual = rows[index]["file"]
        .as_str()
        .filter(|path| *path == expected)
        .ok_or(SessionError::InvalidEdit(
            "custom source has an invalid bundle path",
        ))?;
    String::from_utf8(read(document, actual, SCRIPT_LIMIT)?)
        .map_err(|_| SessionError::InvalidEdit("custom source is not UTF-8"))
}

pub(crate) fn read(
    document: &ProjectDocument,
    path: &str,
    maximum: usize,
) -> Result<Vec<u8>, SessionError> {
    let file = File::open(document.resolve_bundle_file(path)?)?;
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(SessionError::InvalidEdit(
            "custom asset exceeds its size limit",
        ));
    }
    Ok(bytes)
}

pub(crate) fn script_rows<'a>(
    manifest: &'a mut Value,
    field: &'static str,
) -> Result<&'a mut Vec<Value>, SessionError> {
    if manifest["scripting"].is_null() {
        manifest["scripting"] = json!({"items":[]});
    }
    list(&mut manifest["scripting"], field)
}

pub(crate) fn unique_row(
    rows: &[Value],
    field: &str,
    value: &str,
) -> Result<Option<usize>, SessionError> {
    let mut matches = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row[field].as_str() == Some(value));
    let first = matches.next().map(|(index, _)| index);
    if matches.next().is_some() {
        return Err(SessionError::InvalidEdit("duplicate script asset identity"));
    }
    Ok(first)
}
