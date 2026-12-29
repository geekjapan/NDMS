// SPDX-License-Identifier: AGPL-3.0-only
// Custom device presets follow Nota PresetService.cs and CustomDeviceService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::BTreeMap;

use ndms_custom::{
    Kind, MAX_SAMPLE_PCM_BYTES, MAX_SAMPLE_SECONDS, Parameter, ProgramDigest, SavedState,
};
use ndms_racks::{Child, Payload};
use serde_json::json;

use super::{PresetTarget, TAG, UNSUPPORTED, read_node};
use crate::device::{clipboard::assets::CustomAssets, code, get, get_mut, insert};
use crate::edit::{Candidate, object};
use crate::identity::DevicePosition;
use crate::program_authoring::{
    CustomControls, SCRIPT_LIMIT, STATE_LIMIT, custom_kind, read, sample_bytes, source_file,
    split_slots, state,
};
use crate::{DeviceKind, ProjectSession, SessionError, TrackId, device_patch};

const INVALID: SessionError = SessionError::InvalidEdit("invalid Custom device preset");
const MISSING: SessionError =
    SessionError::InvalidEdit("Custom device preset has no script for its state");
const UNREADABLE: SessionError =
    SessionError::InvalidEdit("Custom device script cannot be read from this preset");

/// Native state, the script it names and its samples. Both maps use content fingerprints.
/// Applying one never approves its script.
///
/// A file from Nota can lack the script, or the state as well (PresetService.cs:88-104).
/// Such a device is off until it gets a script that the user approves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomPreset {
    pub state: Vec<u8>,
    pub scripts: BTreeMap<String, String>,
    pub samples: BTreeMap<String, Vec<u8>>,
    /// Knob values by name, for a preset without a state. A device in place takes the names
    /// that it knows, and its other knobs return to their defaults.
    pub controls: BTreeMap<String, f32>,
}

pub fn custom_preset_kind(kind: DeviceKind) -> i32 {
    match kind {
        DeviceKind::Audio => 28,
        DeviceKind::Midi => 7,
        DeviceKind::Instrument => 20,
    }
}

/// The device kind accepted by [`CustomPreset`], if this is a Custom device.
pub fn is_custom(kind: DeviceKind, builtin: i32) -> bool {
    builtin == custom_preset_kind(kind)
}

fn program_kind(kind: DeviceKind) -> Kind {
    match kind {
        DeviceKind::Audio => Kind::Audio,
        DeviceKind::Midi => Kind::Midi,
        DeviceKind::Instrument => Kind::Instrument,
    }
}

fn digest(bytes: &[u8; 32]) -> String {
    ProgramDigest::from_bytes(*bytes).to_string()
}

fn samples(state: &SavedState) -> impl Iterator<Item = ProgramDigest> + '_ {
    state
        .sample_fingerprints()
        .into_iter()
        .flatten()
        .filter(|bytes| **bytes != [0; 32])
        .map(|bytes| ProgramDigest::from_bytes(*bytes))
}

impl CustomPreset {
    pub fn capture(
        session: &ProjectSession,
        track: TrackId,
        kind: DeviceKind,
        index: usize,
    ) -> Result<Self, SessionError> {
        let document = session.document();
        let row = read_node(session, track, kind, index).ok_or(UNSUPPORTED)?;
        custom_kind(kind, row)?;
        let saved = state(document, row)?.ok_or(SessionError::InvalidEdit(
            "write a script for this Custom device before saving a preset",
        ))?;
        let fingerprint = digest(saved.source_fingerprint());
        let sources = document.manifest()["scripting"]["devices"].as_array();
        let has_source = sources
            .into_iter()
            .flatten()
            .any(|source| source["fingerprint"] == fingerprint.as_str());
        let (saved, scripts) = if has_source {
            let controls = CustomControls::read(document, document.manifest(), kind, row)?;
            let values = controls
                .parameters
                .iter()
                .map(|parameter| (parameter.id, controls.value(row, parameter)))
                .collect();
            let saved = SavedState::from_parts(
                *saved.source_fingerprint(),
                values,
                saved.sample_fingerprints().copied(),
            )?;
            let source = source_file(document, document.manifest(), &saved)?;
            (saved, [(fingerprint, source)].into())
        } else {
            // The device still waits for its script. Its preset waits too.
            (saved, BTreeMap::new())
        };
        let mut files = BTreeMap::new();
        for fingerprint in samples(&saved) {
            let reference = format!("custom/samples/{fingerprint}.wav");
            // Nota also saves a device with a missing or changed sample. That slot stays empty.
            if document.resolve_bundle_file(&reference).is_err() {
                continue;
            }
            let wav = read(document, &reference, MAX_SAMPLE_PCM_BYTES + 44)?;
            if ProgramDigest::of(&wav) == fingerprint {
                files.insert(fingerprint.to_string(), wav);
            }
        }
        let preset = Self {
            state: saved.to_bytes(),
            scripts,
            samples: files,
            controls: BTreeMap::new(),
        };
        preset.check(kind)?;
        Ok(preset)
    }

    /// The preset holds the script that its state names.
    pub fn is_complete(&self) -> bool {
        self.saved()
            .ok()
            .flatten()
            .is_some_and(|saved| self.source(&saved).is_some())
    }

    fn saved(&self) -> Result<Option<SavedState>, SessionError> {
        if self.state.len() > STATE_LIMIT {
            return Err(INVALID);
        }
        Ok(match self.state.as_slice() {
            [] => None,
            state => Some(SavedState::from_bytes(state)?),
        })
    }

    fn source(&self, saved: &SavedState) -> Option<&str> {
        let source = self.scripts.get(&digest(saved.source_fingerprint()))?;
        Some(source)
    }

    /// Check the state, its script and the device kind without staging anything.
    /// The script may be missing.
    pub fn check(&self, kind: DeviceKind) -> Result<(), SessionError> {
        match self.saved()? {
            None if self.scripts.is_empty() && self.samples.is_empty() => {
                let valid = |value: &f32| (0.0..=1.0).contains(value);
                self.controls
                    .values()
                    .all(valid)
                    .then_some(())
                    .ok_or(INVALID)
            }
            Some(saved) if self.controls.is_empty() => {
                if saved.sample_fingerprints().is_some() && kind != DeviceKind::Instrument {
                    return Err(INVALID);
                }
                if self.source(&saved).is_some() {
                    self.program(kind)?;
                }
                Ok(())
            }
            _ => Err(INVALID),
        }
    }

    /// The knob names and normalized values, for readers that match parameters by name.
    pub fn named_values(&self, kind: DeviceKind) -> Result<Vec<(String, f32)>, SessionError> {
        if !self.is_complete() {
            let controls = self.controls.iter();
            return Ok(controls
                .map(|(name, value)| (name.clone(), *value))
                .collect());
        }
        let (saved, _, parameters) = self.program(kind)?;
        Ok(parameters
            .into_iter()
            .map(|parameter| {
                let value = saved
                    .values()
                    .iter()
                    .find(|(id, _)| *id == parameter.id)
                    .map_or_else(
                        || parameter.normalized(parameter.default) as f32,
                        |(_, value)| *value,
                    );
                (parameter.name, value)
            })
            .collect())
    }

    fn program(
        &self,
        kind: DeviceKind,
    ) -> Result<(SavedState, &str, Vec<Parameter>), SessionError> {
        let saved = self.saved()?.ok_or(MISSING)?;
        if saved.sample_fingerprints().is_some() && kind != DeviceKind::Instrument {
            return Err(INVALID);
        }
        let source = self.source(&saved).ok_or(MISSING)?;
        if source.len() > SCRIPT_LIMIT || source.contains('\0') {
            return Err(UNREADABLE);
        }
        let (text, slots) = split_slots(source)?;
        let (_, program) = device_patch::compile_saved(text, &slots, saved.source_fingerprint())
            .map_err(|_| UNREADABLE)?;
        if program.kind != program_kind(kind)
            || program.source_fingerprint != *saved.source_fingerprint()
        {
            return Err(UNREADABLE);
        }
        Ok((saved, source, program.parameters))
    }

    /// Keep only what the state names. Damaged samples stay missing, as in Nota.
    fn assets(
        &self,
        saved: &SavedState,
        source: Option<&str>,
    ) -> Result<CustomAssets, SessionError> {
        let mut total = 0usize;
        let mut files = BTreeMap::new();
        for fingerprint in samples(saved) {
            let name = fingerprint.to_string();
            let Some(wav) = self
                .samples
                .get(&name)
                .filter(|wav| !files.contains_key(&name) && ProgramDigest::of(wav) == fingerprint)
            else {
                continue;
            };
            let Some(size) = sample_bytes(wav, MAX_SAMPLE_PCM_BYTES, MAX_SAMPLE_SECONDS) else {
                continue;
            };
            total = total.saturating_add(size);
            if total > MAX_SAMPLE_PCM_BYTES {
                return Err(SessionError::InvalidEdit(
                    "custom samples exceed 128 MiB per instrument",
                ));
            }
            files.insert(name, wav.clone());
        }
        Ok(CustomAssets {
            sources: source
                .map(|source| (digest(saved.source_fingerprint()), source.to_owned()))
                .into_iter()
                .collect(),
            samples: files,
        })
    }
}

pub(in crate::device) fn apply(
    edit: &mut Candidate<'_>,
    target: PresetTarget,
    kind: DeviceKind,
    preset: &CustomPreset,
) -> Result<(), SessionError> {
    preset.check(kind)?;
    let saved = preset.saved()?;
    let builtin = custom_preset_kind(kind);
    let (track, index) = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            crate::track_authoring::instrument(edit, builtin as u32, None)?;
            (edit.ids.0.len() - 1, 0)
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            let track = edit.track_index(track)?;
            let frozen = &edit.manifest["tracks"][track]["frozenState"];
            if !frozen.is_null() && frozen != "" {
                return Err(SessionError::InvalidEdit("select an unfrozen track"));
            }
            let index = edit.ids.0[track].devices(kind).len();
            insert(edit, track, kind, builtin, index)?;
            (track, index)
        }
        PresetTarget::InPlace { track, index } => {
            let track = edit.track_index(track)?;
            if index >= edit.ids.0[track].devices(kind).len() {
                return Err(SessionError::InvalidEdit("device not found"));
            }
            (track, index)
        }
        _ => {
            return Err(SessionError::InvalidEdit(
                "preset target has the wrong device family",
            ));
        }
    };
    let pos = DevicePosition { track, kind, index };
    let row = get(edit, pos);
    if code(row, kind)? != builtin {
        return Err(SessionError::InvalidEdit(
            "preset needs a matching built-in device",
        ));
    }
    custom_kind(kind, row)?;
    let Some(saved) = saved else {
        // Nota refuses an instrument without a state here (PresetService.cs:886-891).
        if kind == DeviceKind::Instrument && matches!(target, PresetTarget::InPlace { .. }) {
            return Err(MISSING);
        }
        return apply_controls(edit, pos, &preset.controls);
    };
    let assets = preset.assets(&saved, preset.source(&saved))?;
    let row = get(edit, pos);
    if let Some(previous) = row["state"].as_str() {
        edit.state_prune_candidates.insert(previous.to_owned());
    }
    assets.stage(edit)?;
    let reference = edit.stage_tracked_state(&saved.to_bytes())?;
    let row = object(get_mut(edit, pos)?, "custom device")?;
    row.insert("state".into(), json!(reference));
    // The state now holds every value. The next plan binds the program again after review.
    for field in [
        "params",
        "ndmsCustomInstance",
        "ndmsCustomProgram",
        "ndmsCustomDisabled",
        TAG,
    ] {
        row.remove(field);
    }
    Ok(())
}

/// Add the device to a rack chain. It passes the sound on until the user approves its script
/// there. A preset without a state has no script to add.
pub(crate) fn rack_child(
    edit: &mut Candidate<'_>,
    preset: &CustomPreset,
) -> Result<Child, SessionError> {
    let kind = DeviceKind::Audio;
    preset.check(kind)?;
    let saved = preset.saved()?.ok_or(MISSING)?;
    preset.assets(&saved, preset.source(&saved))?.stage(edit)?;
    Ok(Child {
        kind: custom_preset_kind(kind),
        payload: Payload::Bytes(saved.to_bytes()),
        ..Child::default()
    })
}

/// Set the knobs that the running script has. A device without a script has none
/// (PresetService.cs:385-407).
fn apply_controls(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    controls: &BTreeMap<String, f32>,
) -> Result<(), SessionError> {
    if controls.is_empty() || state(&edit.document, get(edit, pos))?.is_none() {
        return Ok(());
    }
    let parameters =
        CustomControls::read(&edit.document, &edit.manifest, pos.kind, get(edit, pos))?.parameters;
    for parameter in parameters {
        let value = controls.get(&parameter.name).copied();
        let value = value.unwrap_or_else(|| parameter.normalized(parameter.default) as f32);
        crate::program_authoring::set_parameter_at(edit, pos, parameter.id, value)?;
    }
    Ok(())
}
