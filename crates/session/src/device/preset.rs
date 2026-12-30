// SPDX-License-Identifier: AGPL-3.0-only
// Preset semantics adapted from Nota DAW PresetService.cs and PresetEdit.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use ndms_effects::ParameterInfo;
use ndms_instruments::aurora_authoring::{KIND as AURORA, PresetTables};
use ndms_instruments::twin_authoring::{PresetPatterns, TwinProgram};
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::identity::DevicePosition;
use crate::{DeviceKind, ProjectSession, SessionError, TrackId, TrackKind};

use super::{
    Location, code, defaults, get, get_mut, insert, insert_master, master_row, read_native_state,
    set_native_state, set_parameter,
};

mod grain;
pub(crate) use grain::GrainInput;
pub use grain::{GrainSample, GrainSource};
mod sampler;
mod twin;
pub use sampler::{MAX_SAMPLER_STATE_BYTES, SamplerPreset, SamplerSource};
mod effect;
pub use effect::{MAX_EFFECT_STATE_BYTES, capture_effect_state};
mod mosaic;
pub use mosaic::MosaicPreset;
mod custom;
pub(super) use custom::apply as apply_custom;
pub(crate) use custom::rack_child;
pub use custom::{CustomPreset, custom_preset_kind, is_custom};
mod rack;
pub(super) use rack::apply as apply_rack;
pub(crate) use rack::fill_nested_drum;
pub use rack::{RackGrainSample, RackPreset, capture_rack, rack_preset_label};

const TAG: &str = "preset";
/// An External MIDI instrument has no controls. Its preset only places the device.
pub const EXTERNAL_MIDI: i32 = 19;
const UNSUPPORTED: SessionError = SessionError::InvalidEdit("device preset is unavailable");
const MASTER_AUDIO_ONLY: SessionError =
    SessionError::InvalidEdit("Master only accepts audio effects");
const VIEW_FLAGS: u32 = ParameterInfo::EDITOR_VIEW | ParameterInfo::NO_PRESET;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetTarget {
    NewTrack,
    Append(TrackId),
    InPlace { track: TrackId, index: usize },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PresetPatch {
    pub kind: DeviceKind,
    pub builtin_kind: i32,
    pub values: Vec<Option<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain_source: Option<GrainSource>,
    #[serde(skip)]
    pub grain_sample: Option<GrainSample>,
    #[serde(skip)]
    sampler: Option<SamplerPreset>,
    #[serde(skip)]
    aurora_tables: Option<PresetTables>,
    #[serde(skip)]
    twin_patterns: Option<PresetPatterns>,
    /// EQ band text or Fusion state. Empty EQ text clears the labels on the device.
    #[serde(skip)]
    effect_state: Arc<[u8]>,
    #[serde(skip)]
    mosaic: Option<Arc<MosaicPreset>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactoryPreset {
    pub id: String,
    pub category: String,
    pub kind: DeviceKind,
    pub builtin_kind: i32,
    pub grain_source: Option<GrainSource>,
    named_params: BTreeMap<String, f32>,
    twin_pattern: Option<twin::FactoryPattern>,
}

impl FactoryPreset {
    pub fn name(&self) -> &str {
        self.id.split_once('/').expect("factory preset group").1
    }

    pub fn placement_patch(&self) -> Option<PresetPatch> {
        self.patch(self.kind == DeviceKind::Instrument && self.builtin_kind == 10)
    }

    pub fn patch(&self, reset: bool) -> Option<PresetPatch> {
        let mut patch =
            PresetPatch::factory(self.kind, self.builtin_kind, &self.named_params, reset)?;
        patch.grain_source = self.grain_source;
        if let Some(pattern) = &self.twin_pattern {
            patch.twin_patterns = Some(pattern.patterns().ok()?);
        }
        Some(patch)
    }
}

/// Include sample-backed rows, in Nota's order, for consumers that can prepare Mosaic programs.
/// The parameter-only catalog and its callers continue to expose just Mosaic Init.
pub fn browser_factory_catalog() -> impl Iterator<Item = &'static FactoryPreset> {
    static MOSAIC: OnceLock<Vec<FactoryPreset>> = OnceLock::new();
    let multisamples = MOSAIC.get_or_init(|| {
        crate::factory_mosaic_presets()
            .iter()
            .filter(|preset| preset.name != "Init")
            .map(|preset| FactoryPreset {
                id: format!("mosaic/{}", preset.name),
                category: preset.folder.into(),
                kind: DeviceKind::Instrument,
                builtin_kind: 17,
                grain_source: None,
                twin_pattern: None,
                named_params: preset
                    .parameters()
                    .into_iter()
                    .map(|(id, value)| (id.to_owned(), value))
                    .collect(),
            })
            .collect()
    });
    let presets = factory_catalog();
    let init = presets.iter().position(|preset| preset.id == "mosaic/Init");
    let (before, after) = presets.split_at(init.map_or(presets.len(), |index| index + 1));
    before.iter().chain(multisamples).chain(after)
}

pub fn factory_catalog() -> &'static [FactoryPreset] {
    static PRESETS: OnceLock<Vec<FactoryPreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        include_str!("preset/factory.jsonl")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                serde_json::from_str::<FactoryPreset>(line).expect("compiled factory preset")
            })
            .filter(|preset| preset.patch(false).is_some())
            .collect()
    })
}

pub fn read_address(index: i32, midi_effect: bool) -> (DeviceKind, usize) {
    if index < 0 {
        (DeviceKind::Instrument, 0)
    } else if midi_effect {
        (DeviceKind::Midi, index as usize)
    } else {
        (DeviceKind::Audio, index as usize)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PresetTag {
    id: String,
    name: String,
    loaded: Vec<f32>,
}

#[derive(Default, Serialize)]
pub struct PresetState {
    pub id: String,
    pub name: String,
    pub modified: bool,
}

impl PresetState {
    pub fn sanitized(mut self) -> Self {
        if !self.id.is_empty()
            && !valid_preset_name(&self.id)
            && !browser_factory_catalog().any(|preset| preset.id == self.id)
        {
            self.id.clear();
        }
        if !valid_preset_name(&self.name) {
            self.name.clear();
        }
        self
    }
}

pub fn valid_preset_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 120
        && !name.starts_with('.')
        && !name.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

struct Control {
    name: std::borrow::Cow<'static, str>,
    minimum: f32,
    maximum: f32,
    default: f32,
    editable: bool,
    compare: bool,
}

impl Control {
    fn selectable(&self, value: f32) -> bool {
        self.editable && (self.minimum..=self.maximum).contains(&value)
    }
}

fn controls(kind: DeviceKind, builtin: i32) -> Option<Vec<Control>> {
    let controls = match kind {
        DeviceKind::Audio => {
            let builtin = u32::try_from(builtin).ok()?;
            if !ndms_effects::builtin_is_supported(builtin) {
                return None;
            }
            ndms_effects::builtin_parameters(builtin)?
                .iter()
                .enumerate()
                .map(|(index, control)| {
                    let editable = control.flags & VIEW_FLAGS == 0
                        && ndms_effects::CvOutput::from_parameter(builtin, index).is_none();
                    Control {
                        name: control.name.into(),
                        minimum: control.minimum,
                        maximum: control.maximum,
                        default: control.default,
                        editable,
                        compare: editable && control.flags & ParameterInfo::DISPLAY_STATE == 0,
                    }
                })
                .collect()
        }
        DeviceKind::Midi => {
            let effect = *MidiEffectKind::ALL.get(usize::try_from(builtin).ok()?)?;
            (0..effect.param_count())
                .filter_map(|index| effect.param(index))
                .map(|control| {
                    let editable = !matches!(control.name.as_ref(), "View" | "Learn");
                    Control {
                        name: control.name,
                        minimum: control.min,
                        maximum: control.max,
                        default: control.default,
                        editable,
                        compare: editable,
                    }
                })
                .collect()
        }
        DeviceKind::Instrument if builtin == EXTERNAL_MIDI => Vec::new(),
        DeviceKind::Instrument => {
            if builtin != 1 && ndms_instruments::parameter_values(builtin, None).is_err() {
                return None;
            }
            ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == builtin)?
                .parameters
                .iter()
                .map(|control| {
                    let editable = control.id != "view";
                    Control {
                        name: control.id.into(),
                        minimum: 0.,
                        maximum: 1.,
                        default: control.default,
                        editable,
                        compare: editable,
                    }
                })
                .collect()
        }
    };
    Some(controls)
}

impl PresetPatch {
    fn controls_only(kind: DeviceKind, builtin_kind: i32, values: Vec<Option<f32>>) -> Self {
        Self {
            kind,
            builtin_kind,
            values,
            grain_source: None,
            grain_sample: None,
            sampler: None,
            aurora_tables: None,
            twin_patterns: None,
            effect_state: [].into(),
            mosaic: None,
        }
    }

    pub fn instrument_track_name(&self) -> Option<&'static str> {
        (self.kind == DeviceKind::Instrument).then_some(())?;
        if self.builtin_kind == EXTERNAL_MIDI {
            return Some(TrackKind::DEFAULT_INSTRUMENT_NAME);
        }
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == self.builtin_kind)
            .map(|entry| entry.slug)
    }

    /// Stored values by the names in Nota preset files. View settings are not part of a sound.
    pub fn named_values(&self) -> Option<BTreeMap<String, f32>> {
        let controls = controls(self.kind, self.builtin_kind)?;
        (controls.len() == self.values.len()).then(|| {
            controls
                .into_iter()
                .zip(&self.values)
                .filter(|(control, _)| control.editable)
                .filter_map(|(control, value)| Some((control.name.into_owned(), (*value)?)))
                .collect()
        })
    }

    pub fn twin_patterns(&self) -> Option<&PresetPatterns> {
        self.twin_patterns.as_ref()
    }

    pub fn with_twin_patterns(mut self, patterns: PresetPatterns) -> Option<Self> {
        if self.kind != DeviceKind::Instrument || self.builtin_kind != 18 {
            return None;
        }
        self.twin_patterns = Some(patterns);
        Some(self)
    }

    pub fn with_aurora_tables(mut self, tables: PresetTables) -> Option<Self> {
        if self.kind != DeviceKind::Instrument || self.builtin_kind != AURORA {
            return None;
        }
        self.aurora_tables = Some(tables);
        Some(self)
    }

    pub fn from_values(kind: DeviceKind, builtin_kind: i32, values: &[f64]) -> Option<Self> {
        let controls = controls(kind, builtin_kind)?;
        if values.len() != controls.len() || !controls.iter().any(|control| control.editable) {
            return None;
        }
        let values = controls
            .iter()
            .zip(values)
            .map(|(control, &value)| {
                let value = value as f32;
                if control.editable {
                    control.selectable(value).then_some(Some(value))
                } else {
                    Some(None)
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self::controls_only(kind, builtin_kind, values))
    }

    pub fn factory(
        kind: DeviceKind,
        builtin_kind: i32,
        named: &BTreeMap<String, f32>,
        reset: bool,
    ) -> Option<Self> {
        let controls = controls(kind, builtin_kind)?;
        if controls.is_empty() {
            return None;
        }
        let (patch, matched) = Self::named(kind, builtin_kind, &controls, named, reset);
        (matched || named.is_empty()).then_some(patch)
    }

    /// Read the controls of a preset file (PresetService.cs:299-441, 593-603 and 846-857).
    /// `None` in the result means that the device keeps its value.
    pub fn from_file(
        kind: DeviceKind,
        builtin_kind: i32,
        named: &BTreeMap<String, f32>,
        positional: &[f32],
    ) -> Option<Self> {
        let controls = controls(kind, builtin_kind)?;
        if kind == DeviceKind::Instrument || !named.is_empty() {
            let (mut patch, _) = Self::named(kind, builtin_kind, &controls, named, true);
            if kind == DeviceKind::Midi {
                patch.convert_legacy_midi(named);
            }
            return Some(patch);
        }
        let mut patch = Self::controls_only(kind, builtin_kind, vec![None; controls.len()]);
        if kind == DeviceKind::Audio {
            for (index, (slot, control)) in patch.values.iter_mut().zip(&controls).enumerate() {
                let name = control.name.as_ref();
                *slot = if !control.editable {
                    None
                } else if builtin_kind == 16 && index == 10 && positional.len() <= 10 {
                    Some(0.)
                } else if let Some(value) = positional.get(index) {
                    Some(value.clamp(control.minimum, control.maximum))
                } else {
                    (builtin_kind == 27
                        && matches!(
                            name,
                            "Mute low" | "Mute high" | "Pre" | "Post" | "Pre enabled"
                        ))
                    .then_some(control.default)
                };
            }
        }
        Some(patch)
    }

    /// Chord, Length and Velocity presets from before their current controls.
    fn convert_legacy_midi(&mut self, named: &BTreeMap<String, f32>) {
        let read = |values: &[Option<f32>], index: usize| values[index].unwrap_or_default();
        let values = &mut self.values;
        let missing = |name: &str| !named.contains_key(name);
        if self.builtin_kind == 1 && missing("On 1") && values.len() >= 22 {
            for voice in 0..6 {
                let on = read(values, voice).abs() >= 0.5;
                values[16 + voice] = Some(f32::from(on));
            }
        }
        if self.builtin_kind == 3 && !missing("Rate") && missing("Division") && values.len() >= 12 {
            let rate = read(values, 0).round_ties_even().clamp(0., 3.) as usize;
            values[11] = Some([1., 2., 6., 3.][rate]);
            values[7] = Some(-read(values, 7));
        }
        if self.builtin_kind == 4 && missing("Random On") && values.len() >= 8 {
            values[7] = Some(f32::from(read(values, 3) > 0.));
        }
    }

    fn named(
        kind: DeviceKind,
        builtin_kind: i32,
        controls: &[Control],
        named: &BTreeMap<String, f32>,
        reset: bool,
    ) -> (Self, bool) {
        let mut values = Vec::with_capacity(controls.len());
        let mut matched = false;
        for control in controls {
            let name = control.name.as_ref();
            let lookup = if kind == DeviceKind::Audio
                && builtin_kind == 22
                && name == "Graph"
                && !named.contains_key("Graph")
            {
                named.get("View")
            } else {
                named.get(name)
            };
            let lookup = lookup.or_else(|| {
                if kind != DeviceKind::Instrument
                    || builtin_kind != 1
                    || ["fattack", "fdecay", "fsustain", "frelease"]
                        .iter()
                        .any(|key| named.contains_key(*key))
                {
                    return None;
                }
                name.strip_prefix('f')
                    .filter(|key| matches!(*key, "attack" | "decay" | "sustain" | "release"))
                    .and_then(|key| named.get(key))
            });
            matched |= lookup.is_some();
            // Trim, loop and voice regions belong to the loaded samples.
            let preserve_region = kind == DeviceKind::Instrument
                && match builtin_kind {
                    1 => matches!(name, "start" | "end" | "loopstart" | "loopend"),
                    12 => ["_start", "_length", "_reverse"]
                        .iter()
                        .any(|suffix| name.ends_with(suffix)),
                    _ => false,
                };
            let value = if !control.editable {
                None
            } else if let Some(value) = lookup {
                // Nota clamps preset values at the device setter.
                Some(value.clamp(control.minimum, control.maximum))
            } else if kind == DeviceKind::Audio && builtin_kind == 16 && name == "Range" {
                Some(0.)
            } else if reset && !preserve_region {
                Some(control.default)
            } else {
                None
            };
            values.push(value);
        }
        (Self::controls_only(kind, builtin_kind, values), matched)
    }
}

fn current_values(
    document: &ProjectDocument,
    node: &Value,
    kind: DeviceKind,
    builtin: i32,
) -> Result<Vec<f32>, SessionError> {
    match kind {
        DeviceKind::Instrument if builtin == EXTERNAL_MIDI => Ok(Vec::new()),
        DeviceKind::Instrument if builtin == 1 && node["state"].is_null() => Ok(
            ndms_instruments::sampler_parameter_values(&node["sampler"])?,
        ),
        DeviceKind::Instrument => {
            let mut params = ndms_instruments::read_parameter_values(document, node)?;
            if builtin == 10 {
                let legacy = grain::legacy_parameters(node, params.len())?;
                params[..legacy.len()].copy_from_slice(&legacy);
            }
            Ok(params)
        }
        DeviceKind::Midi => Ok(ndms_midi_effects::parameter_values(node)?),
        DeviceKind::Audio => {
            let mut values = defaults(kind, builtin).ok_or(UNSUPPORTED)?;
            let stored = node["params"].as_array();
            if builtin == 16 && stored.is_none_or(|values| values.len() <= 10) && values.len() > 10
            {
                values[10] = 0.;
            }
            if let Some(stored) = stored {
                for (slot, value) in values.iter_mut().zip(stored) {
                    *slot = value
                        .as_f64()
                        .ok_or(SessionError::MalformedField("params"))?
                        as f32;
                }
            }
            Ok(values)
        }
    }
}

fn locate(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Option<Location> {
    session.device_id(track, kind, index)?;
    if track == TrackId::MASTER {
        return Some(Location::Master(index));
    }
    let track = session.track_index(track)?;
    Some(DevicePosition { track, kind, index }.into())
}

fn read_node(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Option<&Value> {
    Some(locate(session, track, kind, index)?.node(session.document().manifest()))
}

fn capture_controls(device: &Value, kind: DeviceKind) -> Result<(i32, usize), SessionError> {
    let builtin = code(device, kind)?;
    if (kind == DeviceKind::Instrument && !matches!(builtin, 0 | 2 | 5..=18))
        || (kind == DeviceKind::Audio && builtin == 15)
    {
        return Err(UNSUPPORTED);
    }
    let controls = controls(kind, builtin).ok_or(UNSUPPORTED)?;
    if !controls.iter().any(|control| control.editable) {
        return Err(UNSUPPORTED);
    }
    Ok((builtin, controls.len()))
}

/// Describe the controls-only preset target without reading its parameter state.
pub fn capture_target(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Result<(i32, usize), SessionError> {
    capture_controls(
        read_node(session, track, kind, index).ok_or(UNSUPPORTED)?,
        kind,
    )
}

pub fn capture(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Result<(i32, Vec<f32>), SessionError> {
    let device = read_node(session, track, kind, index).ok_or(UNSUPPORTED)?;
    let (builtin, _) = capture_controls(device, kind)?;
    let mut values = current_values(session.document(), device, kind, builtin)?;
    if kind == DeviceKind::Audio
        && builtin == 10
        && values[9] >= 0.5
        && let Some(id) = session.device_id(track, kind, index)
        && let Some(scale) = session.auto_shift_scale_source(id).and_then(|s| s.scale)
    {
        scale.copy_to(|index, value| values[index] = value);
    }
    Ok((builtin, values))
}

impl PresetTag {
    pub fn new(id: String, name: String, loaded: Vec<f32>) -> Self {
        Self { id, name, loaded }
    }

    pub fn capture(device: &Value, parameter_count: usize) -> Option<Self> {
        let tag = &device[TAG];
        if tag["id"].as_str()?.len() > 128
            || tag["name"].as_str()?.len() > 120
            || tag["loaded"].as_array()?.len() > parameter_count
        {
            return None;
        }
        Self::deserialize(tag).ok()
    }

    pub fn state(
        &self,
        kind: DeviceKind,
        builtin: i32,
        values: impl IntoIterator<Item = f32>,
    ) -> PresetState {
        let Some(controls) = controls(kind, builtin) else {
            return PresetState::default();
        };
        let modified =
            self.loaded
                .iter()
                .zip(values)
                .zip(controls)
                .any(|((base, value), control)| {
                    control.compare
                        && (base - value).abs()
                            > (control.maximum - control.minimum).max(1e-6) * 1e-4
                });
        PresetState {
            id: self.id.clone(),
            name: self.name.clone(),
            modified,
        }
    }
}

pub fn state(
    session: &ProjectSession,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> PresetState {
    let tagged = (|| {
        let device = read_node(session, track, kind, index)?;
        let tag = PresetTag::deserialize(&device[TAG]).ok()?;
        let builtin = code(device, kind).ok()?;
        let values = current_values(session.document(), device, kind, builtin).ok()?;
        Some(tag.state(kind, builtin, values))
    })();
    tagged.unwrap_or_default()
}

impl PresetPatch {
    pub fn sampler(&self) -> Option<&SamplerPreset> {
        self.sampler.as_ref()
    }

    fn grain_input(&self) -> Option<GrainInput<'_>> {
        match &self.grain_sample {
            Some(sample) => Some(GrainInput::Embedded(sample, self.grain_source)),
            None => self.grain_source.map(GrainInput::Factory),
        }
    }

    /// A device of this kind can take the preset.
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }

    fn validate(&self) -> Result<(), SessionError> {
        let controls = controls(self.kind, self.builtin_kind).ok_or(UNSUPPORTED)?;
        if self.twin_patterns.is_some()
            && (self.kind != DeviceKind::Instrument || self.builtin_kind != 18)
            || self.aurora_tables.is_some()
                && (self.kind != DeviceKind::Instrument || self.builtin_kind != AURORA)
            || self.grain_input().is_some()
                && (self.kind != DeviceKind::Instrument || self.builtin_kind != 10)
            || self.sampler.is_some()
                && (self.kind != DeviceKind::Instrument || self.builtin_kind != 1)
            || self.mosaic.is_some()
                && (self.kind != DeviceKind::Instrument
                    || self.builtin_kind != crate::mosaic_authoring::MOSAIC)
            || controls.len() != self.values.len()
            || controls
                .iter()
                .zip(&self.values)
                .any(|(control, value)| value.is_some_and(|value| !control.selectable(value)))
        {
            return Err(SessionError::InvalidEdit("invalid preset parameters"));
        }
        effect::validate(self.kind, self.builtin_kind, &self.effect_state)
    }

    /// The values that a rack chain can take. [`Self::twin_patterns`] are loaded apart.
    pub fn rack_parameters(&self) -> Option<Vec<(usize, f32)>> {
        self.validate().ok()?;
        (self.aurora_tables.is_none()
            && self.grain_input().is_none()
            && self.sampler.is_none()
            // Nota leaves the band text of an EQ in a rack alone. A Fusion ignores its state.
            && self.mosaic.is_none())
        .then(|| {
            self.values
                .iter()
                .enumerate()
                .filter_map(|(index, value)| value.map(|value| (index, value)))
                .collect()
        })
    }
}

/// Nota's Master takes audio effects like any track (EngineDevices.cpp:654-668).
pub(super) fn append(
    edit: &mut Candidate<'_>,
    track: TrackId,
    kind: DeviceKind,
    builtin: i32,
) -> Result<Location, SessionError> {
    if track == TrackId::MASTER {
        if kind != DeviceKind::Audio {
            return Err(MASTER_AUDIO_ONLY);
        }
        let index = edit.ids.master_audio_devices_mut().len();
        insert_master(edit, index, master_row(builtin)?)?;
        return Ok(Location::Master(index));
    }
    let track = edit.track_index(track)?;
    let index = edit.ids.0[track].devices(kind).len();
    insert(edit, track, kind, builtin, index)?;
    Ok(DevicePosition { track, kind, index }.into())
}

fn existing(
    edit: &Candidate<'_>,
    track: TrackId,
    kind: DeviceKind,
    index: usize,
) -> Result<Option<Location>, SessionError> {
    if track == TrackId::MASTER {
        if kind != DeviceKind::Audio {
            return Err(MASTER_AUDIO_ONLY);
        }
        let device = edit.ids.master_audio_device_id(index);
        return Ok(device.map(|_| Location::Master(index)));
    }
    let track = edit.track_index(track)?;
    Ok((index < edit.ids.0[track].devices(kind).len())
        .then(|| DevicePosition { track, kind, index }.into()))
}

pub(super) fn apply(
    edit: &mut Candidate<'_>,
    target: PresetTarget,
    patch: &PresetPatch,
    tag: Option<&(String, String)>,
) -> Result<(), SessionError> {
    let kind = patch.kind;
    let builtin = patch.builtin_kind;
    patch.validate()?;
    let location = match target {
        PresetTarget::NewTrack if kind == DeviceKind::Instrument => {
            let name = patch.instrument_track_name().ok_or(UNSUPPORTED)?;
            edit.create_track(TrackKind::Instrument, name)?;
            let track = edit.ids.0.len() - 1;
            let index = 0;
            insert(edit, track, kind, builtin, index)?;
            DevicePosition { track, kind, index }.into()
        }
        PresetTarget::Append(track) if kind != DeviceKind::Instrument => {
            append(edit, track, kind, builtin)?
        }
        PresetTarget::InPlace { track, index } => existing(edit, track, kind, index)?
            .ok_or(SessionError::InvalidEdit("device not found"))?,
        _ => {
            return Err(SessionError::InvalidEdit(
                "preset target has the wrong device family",
            ));
        }
    };
    if code(location.node(&edit.manifest), kind)? != builtin {
        return Err(SessionError::InvalidEdit(
            "preset needs a matching built-in device",
        ));
    }
    if kind == DeviceKind::Instrument {
        apply_instrument(edit, location.track()?, patch)?;
    } else {
        set_controls(edit, location, patch)?;
        // A preset without band text clears it.
        if effect::is_kept(kind, builtin) {
            effect::apply(edit, location, &patch.effect_state)?;
        }
    }
    if let Some((id, name)) = tag {
        if id.is_empty() && name.is_empty() {
            object(location.get_mut(edit)?, "device")?.remove(TAG);
            return Ok(());
        }
        let node = location.node(&edit.manifest);
        let loaded = current_values(&edit.document, node, kind, builtin)?;
        object(location.get_mut(edit)?, "device")?.insert(
            TAG.into(),
            json!(PresetTag {
                id: id.clone(),
                name: name.clone(),
                loaded
            }),
        );
    }
    Ok(())
}

fn apply_instrument(
    edit: &mut Candidate<'_>,
    pos: DevicePosition,
    patch: &PresetPatch,
) -> Result<(), SessionError> {
    let DevicePosition { track, .. } = pos;
    let builtin = patch.builtin_kind;
    if let Some(input) = patch.grain_input() {
        let (asset, root, source) = input.prepare()?;
        let sample_id = crate::PreparedSampleInfo::id_for(asset.info());
        let id = edit.ids.0[track].id;
        crate::prepared_sample::InstrumentSample::new(
            crate::SampleInstrumentKind::Grain,
            asset,
            root,
            "Sample 1".to_owned(),
        )
        .install(edit, id)?;
        let sampler = object(&mut get_mut(edit, pos)?["sampler"], "sampler")?;
        if let Some(id) = source {
            sampler.insert(
                "ndmsGrainSource".into(),
                json!({"id":id, "sampleId":sample_id}),
            );
        } else {
            sampler.remove("ndmsGrainSource");
        }
    }
    if let Some(sampler) = &patch.sampler {
        sampler.apply(edit, pos)?;
    } else if let Some(tables) = &patch.aurora_tables {
        if builtin != AURORA {
            return Err(UNSUPPORTED);
        }
        let original = read_native_state(edit, pos)?;
        let current = ndms_instruments::parameter_values(AURORA, original.as_deref())?;
        let mut edited: Vec<_> = current
            .into_iter()
            .zip(&patch.values)
            .flat_map(|(before, value)| value.unwrap_or(before).to_le_bytes())
            .collect();
        edited.extend(tables.for_device(
            &edit.document,
            get(edit, pos),
            original.as_deref().unwrap_or_default(),
        )?);
        ndms_instruments::aurora_authoring::store_track_state(
            edit.document.to_mut(),
            &mut edit.manifest["tracks"][track]["instrument"],
            &edited,
            None,
        )?;
    } else if builtin == 18 {
        let original = read_native_state(edit, pos)?;
        let mut program = TwinProgram::read(original.as_deref())?;
        program.apply_preset(&patch.values, patch.twin_patterns.as_ref())?;
        if let Some(bytes) = program.edited_state() {
            set_native_state(edit, pos, bytes)?;
        }
    } else if !matches!(builtin, 1 | EXTERNAL_MIDI) {
        let original = read_native_state(edit, pos)?;
        let current = ndms_instruments::parameter_values(builtin, original.as_deref())?;
        let legacy = if builtin == 10 {
            grain::legacy_parameters(get(edit, pos), current.len())?
        } else {
            Vec::new()
        };
        let mut edited = None;
        for (index, (&before, &value)) in current.iter().zip(&patch.values).enumerate() {
            let requested = value.or_else(|| legacy.get(index).copied());
            // Setting a Rhythm macro moves its targets, even from the same macro value.
            let drives_targets = builtin == 12
                && original.is_some()
                && (super::rhythm::MACRO_START..super::rhythm::BANK_PARAM).contains(&index);
            if let Some(value) = requested.filter(|&value| before != value || drives_targets) {
                edited = Some(ndms_instruments::with_parameter_value(
                    builtin,
                    edited.as_deref().or(original.as_deref()),
                    index,
                    value,
                )?);
            }
        }
        if let Some(edited) = edited {
            set_native_state(edit, pos, &edited)?;
        }
        if !legacy.is_empty() {
            object(&mut get_mut(edit, pos)?["sampler"], "sampler")?.remove("params");
        }
        if let Some(mosaic) = &patch.mosaic {
            let id = edit.ids.0[track].id;
            mosaic.apply(edit, id)?;
        }
    } else {
        // A Sampler preset without a program keeps the one on the track.
        set_controls(edit, pos.into(), patch)?;
    }
    Ok(())
}

fn set_controls(
    edit: &mut Candidate<'_>,
    location: Location,
    patch: &PresetPatch,
) -> Result<(), SessionError> {
    for (index, value) in patch.values.iter().enumerate() {
        if let Some(value) = value {
            set_parameter(edit, location, index, f64::from(*value))?;
        }
    }
    Ok(())
}
