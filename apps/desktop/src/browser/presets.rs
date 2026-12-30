// SPDX-License-Identifier: AGPL-3.0-only

pub(super) mod files;

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt,
    hash::Hash,
    path::Path,
    sync::Arc,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use ndms_instruments::aurora_authoring::{self, KIND as AURORA, PresetTables};
use ndms_instruments::twin_authoring::{PresetPatterns, TwinProgram};

use eframe::egui::{self, Ui};
use ndms_session::preset::{
    self, CustomPreset, GrainSample, GrainSource, MosaicPreset, PresetPatch, PresetTarget,
    RackPreset,
};
use ndms_session::{Command, DeviceId, DeviceKind, EditPreview, ProjectSession, Stamp, TrackId};
use serde::de::{self, DeserializeSeed, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{
    BrowserTarget,
    device_drop::WholeDevice,
    library::{Preferences, normalize},
    results,
};
use crate::custom_devices::SOURCE_LIMIT;
use crate::settings::Translation;
use crate::theme::{
    self,
    menu::{self, Glyph},
};
use crate::workspace_ui::project_focus;

mod document;
mod plugin;
use plugin::PortablePlugin;
mod state;
use state::{PortableCustom, PortableMosaic, PortableState};

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
enum Family {
    Audio,
    Midi,
    Sampler,
    Instrument,
}

impl Family {
    fn kind(self) -> DeviceKind {
        match self {
            Self::Audio => DeviceKind::Audio,
            Self::Midi => DeviceKind::Midi,
            Self::Sampler | Self::Instrument => DeviceKind::Instrument,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Audio => "Audio effect",
            Self::Midi => "MIDI effect",
            Self::Sampler => "Sampler",
            Self::Instrument => "Instrument",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Preset {
    #[serde(skip)]
    identity: Arc<()>,
    #[serde(default, skip_serializing_if = "unnumbered")]
    file_id: std::cell::Cell<u64>,
    /// The name of the preset's file. It stays when the preset gets another name.
    #[serde(default, skip_serializing_if = "unnamed")]
    file: std::cell::RefCell<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trash_position: Option<usize>,
    name: String,
    family: Family,
    kind: i64,
    params: Vec<f64>,
    /// Controls that the preset leaves as they are, by index. `params` holds their defaults.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept: Vec<usize>,
    /// A script, a sample or a plug-in of the preset is missing. Assistants are not offered it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
    /// The version of the plug-in list that this preset was last compared with.
    #[serde(skip)]
    compared: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aurora: Option<PortableAuroraTables>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    twin: Option<PortableTwinPatterns>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grain: Option<PortableGrain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sampler: Option<PortableSampler>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rack: Option<PortableRack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin: Option<PortablePlugin>,
    /// The names that Nota gives the plug-ins of this preset, by their order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    nota_plugins: BTreeMap<usize, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect_state: Option<PortableState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mosaic: Option<PortableMosaic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom: Option<PortableCustom>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum PortableGrain {
    Factory(GrainSource),
    Embedded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<GrainSource>,
        #[serde(flatten, with = "GrainFile")]
        sample: GrainSample,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "GrainSample", rename_all = "camelCase")]
struct GrainFile {
    root_note: u8,
    #[serde(serialize_with = "encode_bytes", deserialize_with = "decode_wav")]
    wav: Arc<[u8]>,
}

fn encode_bytes<S: Serializer>(wav: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(wav))
}

fn decode_bytes<'de, D: Deserializer<'de>, const LIMIT: usize>(
    deserializer: D,
) -> Result<Arc<[u8]>, D::Error> {
    let encoded = String::deserialize(deserializer)?;
    if encoded.len() > LIMIT.div_ceil(3) * 4 {
        return Err(de::Error::custom("Preset data exceeds its size limit"));
    }
    let bytes = STANDARD.decode(encoded).map_err(de::Error::custom)?;
    if bytes.len() > LIMIT {
        return Err(de::Error::custom("Preset data exceeds its size limit"));
    }
    Ok(bytes.into())
}

fn decode_wav<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<[u8]>, D::Error> {
    decode_bytes::<D, { ndms_project::MAX_STATE_BYTES }>(deserializer)
}

fn decode_sampler_state<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<[u8]>, D::Error> {
    decode_bytes::<D, { preset::MAX_SAMPLER_STATE_BYTES }>(deserializer)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PortableSampler {
    #[serde(
        serialize_with = "encode_bytes",
        deserialize_with = "decode_sampler_state"
    )]
    state: Arc<[u8]>,
    source: Option<PortableSource>,
}

#[derive(Clone, Deserialize, Serialize)]
struct PortableSource(#[serde(with = "SamplerFile")] preset::SamplerSource);

#[derive(Deserialize, Serialize)]
#[serde(
    remote = "preset::SamplerSource",
    rename_all = "camelCase",
    deny_unknown_fields
)]
struct SamplerFile {
    name: String,
    root_note: u8,
    #[serde(serialize_with = "encode_bytes", deserialize_with = "decode_wav")]
    wav: Arc<[u8]>,
}

#[derive(Clone)]
struct PortableRack(Arc<RackPreset>);

#[derive(Serialize, Deserialize)]
struct RackFile {
    state: String,
    samples: Vec<String>,
    #[serde(
        default,
        rename = "rackGrainSamples",
        skip_serializing_if = "Vec::is_empty"
    )]
    grain_samples: Vec<preset::RackGrainSample>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_custom_sources"
    )]
    custom_sources: BTreeMap<String, String>,
    bypassed: bool,
}

const RACK_SIZE_ERROR: &str = "Rack preset exceeds its size limit";

fn deserialize_custom_sources<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    deserializer.deserialize_map(CustomSources(ndms_project::MAX_STATE_BYTES))
}

struct CustomSources(usize);

impl<'de> Visitor<'de> for CustomSources {
    type Value = BTreeMap<String, String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of Custom program fingerprints and source text")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Self::Value, M::Error> {
        let mut sources = BTreeMap::new();
        let mut remaining = self.0;
        while let Some(digest) = entries.next_key_seed(CustomString::Fingerprint)? {
            let Entry::Vacant(slot) = sources.entry(digest) else {
                return Err(de::Error::custom(
                    "Duplicate rack Custom source fingerprint",
                ));
            };
            remaining = remaining
                .checked_sub(slot.key().len())
                .ok_or_else(|| de::Error::custom(RACK_SIZE_ERROR))?;
            let source = entries.next_value_seed(CustomString::Source(remaining))?;
            remaining -= source.len();
            slot.insert(source);
        }
        Ok(sources)
    }
}

enum CustomString {
    Fingerprint,
    Source(usize),
}

impl<'de> DeserializeSeed<'de> for CustomString {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for CustomString {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fingerprint => f.write_str("a lowercase 64-digit hex fingerprint"),
            Self::Source(_) => f.write_str("bounded Custom source text"),
        }
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<String, E> {
        match self {
            Self::Fingerprint
                if text.len() != 64
                    || !text
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
            {
                return Err(E::custom("Invalid rack Custom source fingerprint"));
            }
            Self::Source(_) if text.len() > SOURCE_LIMIT || text.contains('\0') => {
                return Err(E::custom("Invalid or oversized rack Custom source"));
            }
            Self::Source(remaining) if text.len() > remaining => {
                return Err(E::custom(RACK_SIZE_ERROR));
            }
            _ => {}
        }
        Ok(text.to_owned())
    }
}

impl Serialize for PortableRack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RackFile {
            state: STANDARD.encode(&self.0.state),
            grain_samples: self.0.grain_samples.clone(),
            samples: self
                .0
                .samples
                .iter()
                .map(|sample| STANDARD.encode(sample))
                .collect(),
            custom_sources: self.0.custom_sources.clone(),
            bypassed: self.0.bypassed,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PortableRack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = RackFile::deserialize(deserializer)?;
        let mut remaining = ndms_project::MAX_STATE_BYTES;
        for (digest, source) in &file.custom_sources {
            remaining = remaining
                .checked_sub(digest.len().saturating_add(source.len()))
                .ok_or_else(|| de::Error::custom(RACK_SIZE_ERROR))?;
        }
        let mut decode = |text: &str| {
            if text.len() > remaining.div_ceil(3) * 4 {
                return Err(de::Error::custom(RACK_SIZE_ERROR));
            }
            let bytes = STANDARD.decode(text).map_err(serde::de::Error::custom)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| de::Error::custom(RACK_SIZE_ERROR))?;
            Ok(bytes)
        };
        Ok(Self(Arc::new(RackPreset {
            state: decode(&file.state)?,
            grain_samples: file.grain_samples,
            samples: file
                .samples
                .iter()
                .map(|sample| decode(sample))
                .collect::<Result<_, _>>()?,
            custom_sources: file.custom_sources,
            bypassed: file.bypassed,
        })))
    }
}

#[derive(Clone)]
struct PortableAuroraTables(PresetTables);

impl Serialize for PortableAuroraTables {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(self.0.bytes()))
    }
}

impl<'de> Deserialize<'de> for PortableAuroraTables {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > aurora_authoring::MAX_PRESET_BYTES.div_ceil(3) * 4 {
            return Err(serde::de::Error::custom(
                "Aurora preset exceeds the table size limit",
            ));
        }
        let bytes = STANDARD.decode(encoded).map_err(serde::de::Error::custom)?;
        PresetTables::from_bytes(bytes)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone)]
struct PortableTwinPatterns(PresetPatterns);

impl Serialize for PortableTwinPatterns {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(self.0.bytes()))
    }
}

impl<'de> Deserialize<'de> for PortableTwinPatterns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.len() != PresetPatterns::SIZE.div_ceil(3) * 4 {
            return Err(de::Error::custom("Invalid Twin preset length"));
        }
        let bytes = STANDARD.decode(text).map_err(de::Error::custom)?;
        PresetPatterns::from_bytes(bytes)
            .map(Self)
            .map_err(de::Error::custom)
    }
}

impl super::BrowserState {
    pub(crate) fn mcp_complete_presets(&self) -> Vec<ndms_mcp::UserPreset> {
        // Scripts read only the controls. Data presets must not push any of those past the limit.
        let mut presets = self.mcp_user_presets();
        let free = ndms_mcp::USER_PRESET_LIMIT - presets.len();
        presets.extend(
            self.preferences
                .presets
                .iter()
                .filter_map(Preset::mcp_data)
                .take(free),
        );
        presets
    }

    pub(crate) fn mcp_preset_data(
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
    ) -> Option<&'static str> {
        if PortablePlugin::in_project(session, save).is_some() {
            return Some(
                "The preset includes the plug-in settings last saved in this project. They may include file paths.",
            );
        }
        let device = mcp_device(session, save)?;
        if device.rack_label().is_some() {
            return Some(
                "The preset includes the rack's samples, Custom source and plug-in state.",
            );
        }
        if device.is_custom() {
            return Some("The preset includes the Custom script and samples.");
        }
        let has_state = |track| {
            preset::capture_effect_state(session, track, device.index)
                .is_ok_and(|state| !state.is_empty())
        };
        match (device.family, device.kind) {
            (Family::Audio, 0 | 13) if has_state(device.track) => {
                Some("The preset includes the band names and notes.")
            }
            (Family::Audio, 29) if has_state(device.track) => {
                Some("The preset includes the Fusion state.")
            }
            (Family::Instrument, 17) => {
                let track = session.track_index(device.track)?;
                let instrument = &session.document().manifest()["tracks"][track]["instrument"];
                (!instrument["state"].is_null())
                    .then_some("The preset includes the Mosaic program and samples.")
            }
            (Family::Sampler, _) => Some("The preset includes the Sampler's sample and slices."),
            (Family::Instrument, 10) => Some("The preset includes the Grain sample."),
            (Family::Instrument, 18) => Some("The preset includes the Twin patterns."),
            (Family::Instrument, AURORA) => Some("The preset includes the Aurora tables."),
            _ => None,
        }
    }

    pub(crate) fn twin_part_presets(&self) -> Vec<(String, PresetPatch)> {
        self.preferences
            .presets
            .iter()
            .filter(|p| p.family == Family::Instrument && p.kind == 18)
            .filter_map(|p| Some((p.name.clone(), p.load_patch()?)))
            .collect()
    }
}

fn unnumbered(id: &std::cell::Cell<u64>) -> bool {
    id.get() == 0
}

fn unnamed(file: &std::cell::RefCell<Option<String>>) -> bool {
    file.borrow().is_none()
}

impl Preset {
    fn new(name: String, family: Family, kind: i32) -> Self {
        Self {
            identity: Arc::new(()),
            file_id: Default::default(),
            file: Default::default(),
            trash_position: None,
            name,
            family,
            kind: i64::from(kind),
            params: Vec::new(),
            kept: Vec::new(),
            partial: false,
            compared: 0,
            aurora: None,
            twin: None,
            grain: None,
            sampler: None,
            rack: None,
            plugin: None,
            nota_plugins: BTreeMap::new(),
            effect_state: None,
            mosaic: None,
            custom: None,
        }
    }

    pub(super) fn mcp_publication(&self) -> Option<ndms_mcp::UserPreset> {
        if self.plugin.is_some()
            || !self.kept.is_empty()
            || self.rack.is_some()
            || self.aurora.is_some()
            || self.twin.is_some()
            || self.grain.is_some()
            || self.sampler.is_some()
            || self.effect_state.is_some()
            || self.mosaic.is_some()
            || self.custom.is_some()
            || (self.family == Family::Instrument
                && (self.kind == i64::from(AURORA) || matches!(self.kind, 10 | 18)))
        {
            return None;
        }
        ndms_mcp::UserPreset::new(
            self.name.clone(),
            self.family.kind(),
            i32::try_from(self.kind).ok()?,
            &self.params,
        )
    }

    /// Presets that carry samples, tables, patterns, source, text or device state. The owner shares
    /// these separately.
    fn mcp_data(&self) -> Option<ndms_mcp::UserPreset> {
        if self.partial {
            return None;
        }
        let name = self.name.clone();
        let extra = !self.params.is_empty()
            || self.aurora.is_some()
            || self.twin.is_some()
            || self.grain.is_some()
            || self.sampler.is_some()
            || self.effect_state.is_some()
            || self.mosaic.is_some();
        if let Some(PortableCustom(custom)) = &self.custom {
            let builtin = i32::try_from(self.kind).ok()?;
            let kind = self.family.kind();
            if extra
                || self.rack.is_some()
                || self.plugin.is_some()
                || !preset::is_custom(kind, builtin)
            {
                return None;
            }
            return ndms_mcp::UserPreset::custom(name, kind, custom.clone());
        }
        if let Some(plugin) = &self.plugin {
            let id = self.plugin_state().filter(|_| !extra)?.plugin_id();
            return ndms_mcp::UserPreset::plugin(
                name,
                self.family.kind(),
                id,
                plugin.bytes()?.clone(),
            );
        }
        if let Some(rack) = &self.rack {
            if extra {
                return None;
            }
            let builtin = i32::try_from(self.kind).ok()?;
            return ndms_mcp::UserPreset::rack(name, self.family.kind(), builtin, rack.0.clone());
        }
        let data = match self.family {
            Family::Instrument => matches!(self.kind, 5 | 10 | 18) || self.mosaic.is_some(),
            Family::Sampler => self.mcp_publication().is_none(),
            Family::Audio => self.effect_state.is_some() || !self.kept.is_empty(),
            Family::Midi => !self.kept.is_empty(),
        };
        data.then_some(())?;
        ndms_mcp::UserPreset::with_data(name, self.load_patch()?)
    }

    fn find_missing_parts(&mut self) {
        let kind = self.family.kind();
        let builtin = i32::try_from(self.kind).unwrap_or(-1);
        self.partial = self
            .custom
            .as_ref()
            .is_some_and(|custom| !custom.0.is_complete())
            || self.plugin.as_ref().is_some_and(PortablePlugin::is_waiting)
            || self
                .mosaic
                .as_ref()
                .is_some_and(|mosaic| !mosaic.0.is_complete())
            || self.rack.as_ref().is_some_and(|rack| {
                rack.0.macro_values().is_none() && !rack.0.is_complete(kind, builtin)
            });
    }

    pub(super) fn mcp_complete(&self) -> Option<ndms_mcp::UserPreset> {
        self.mcp_publication().or_else(|| self.mcp_data())
    }

    pub(super) fn mcp_capture(
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
        plugins: &[ndms_plugins::PluginDescriptor],
    ) -> Option<Self> {
        let mut preset = if let Some(plugin) = PortablePlugin::in_project(session, save) {
            plugin.preset(save.display_name.clone(), save.kind)?
        } else {
            mcp_device(session, save)?
                .capture(session, save.display_name.clone())
                .ok()?
        };
        preset.mcp_complete()?;
        preset.name_plugins(plugins);
        Some(preset)
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &'static str {
        self.rack
            .as_ref()
            .and_then(|_| self.rack_kind())
            .unwrap_or(self.family.label())
    }

    fn category(&self) -> &'static str {
        match self.family.kind() {
            DeviceKind::Instrument => "Instruments",
            DeviceKind::Audio => "Audio Effects",
            DeviceKind::Midi => "MIDI Effects",
        }
    }

    fn device_label(&self) -> String {
        if let Some(plugin) = &self.plugin {
            return plugin.name.clone();
        }
        if let Some(label) = self.rack_kind() {
            return label.into();
        }
        if self.family == Family::Sampler {
            return self.family.label().into();
        }
        if self.custom.is_some() {
            return "Custom".into();
        }
        i32::try_from(self.kind)
            .ok()
            .and_then(|kind| crate::devices_editor::registered_slug(self.family.kind(), kind))
            .map_or_else(|| "Other".into(), crate::devices_editor::device_name)
    }

    fn rack_kind(&self) -> Option<&'static str> {
        preset::rack_preset_label(self.family.kind(), i32::try_from(self.kind).ok()?)
    }

    /// Rack and Custom presets replace the whole device, not only its controls.
    fn whole_device(&self) -> Option<WholeDevice> {
        let kind = self.family.kind();
        if let Some(PortableCustom(preset)) = &self.custom {
            let preset = preset.clone();
            return Some(WholeDevice::Custom { kind, preset });
        }
        self.rack_kind()?;
        Some(WholeDevice::Rack {
            kind,
            builtin: i32::try_from(self.kind).ok()?,
            preset: self.rack.as_ref()?.0.clone(),
        })
    }

    fn device_command(&self, target: PresetTarget) -> Option<Command> {
        Some(self.whole_device()?.command(target))
    }

    pub(super) fn palette_device(&self) -> Option<PaletteDevice> {
        let contents = match self.plugin_state() {
            Some(state) => Contents::Plugin(state.clone()),
            None => Contents::Whole(self.whole_device()?),
        };
        Some(PaletteDevice {
            identity: self.identity.clone(),
            name: self.name.clone(),
            device_label: self.device_label(),
            stage: self.family.kind(),
            builtin: i32::try_from(self.kind).ok()?,
            contents,
        })
    }

    pub(super) fn palette_patch(&self) -> Option<PresetPatch> {
        if self.plugin.is_some() || self.rack.is_some() || self.custom.is_some() {
            return None;
        }
        let builtin = i32::try_from(self.kind).ok()?;
        if let Some(sampler) = &self.sampler {
            if self.family != Family::Sampler
                || builtin != 1
                || self.grain.is_some()
                || self.aurora.is_some()
            {
                return None;
            }
            return preset::SamplerPreset {
                state: sampler.state.clone(),
                source: sampler.source.as_ref().map(|source| source.0.clone()),
            }
            .patch();
        }
        if self.family == Family::Sampler {
            if builtin != 1
                || self.params.is_empty()
                || self.grain.is_some()
                || self.aurora.is_some()
            {
                return None;
            }
            let mut values = DeviceKind::Instrument.builtin_parameter_defaults(builtin)?;
            values
                .get_mut(..self.params.len())?
                .copy_from_slice(&self.params);
            let mut patch = PresetPatch::from_values(DeviceKind::Instrument, builtin, &values)?;
            patch.values[self.params.len()..].fill(None);
            return self.keep_controls(patch);
        }
        if (self.family, builtin) == (Family::Instrument, preset::EXTERNAL_MIDI) {
            // The device has no controls of its own.
            let bare = self.params.is_empty()
                && self.kept.is_empty()
                && self.grain.is_none()
                && self.twin.is_none()
                && self.aurora.is_none()
                && self.effect_state.is_none()
                && self.mosaic.is_none();
            bare.then_some(())?;
            return PresetPatch::from_file(DeviceKind::Instrument, builtin, &BTreeMap::new(), &[]);
        }
        let patch = PresetPatch::from_values(self.family.kind(), builtin, &self.params)?;
        let mut patch = self.keep_controls(patch)?;
        if let Some(grain) = &self.grain {
            if self.family != Family::Instrument || builtin != 10 || self.aurora.is_some() {
                return None;
            }
            match grain {
                PortableGrain::Factory(source) => patch.grain_source = Some(*source),
                PortableGrain::Embedded { sample, source } => {
                    patch.grain_sample = Some(sample.clone());
                    patch.grain_source = *source;
                }
            }
        }
        if let Some(patterns) = &self.twin {
            if self.family != Family::Instrument || self.aurora.is_some() {
                return None;
            }
            patch = patch.with_twin_patterns(patterns.0.clone())?;
        }
        if let Some(PortableState(state)) = &self.effect_state {
            patch = patch.with_effect_state(state.clone())?;
        }
        if let Some(PortableMosaic(mosaic)) = &self.mosaic {
            patch = patch.with_mosaic(mosaic.clone())?;
        }
        Some(patch)
    }

    fn keep_controls(&self, mut patch: PresetPatch) -> Option<PresetPatch> {
        for &index in &self.kept {
            *patch.values.get_mut(index)? = None;
        }
        Some(patch)
    }

    pub(super) fn audition_patch(&self) -> Option<PresetPatch> {
        let kind = self.family.kind();
        let builtin = i32::try_from(self.kind).ok()?;
        if !super::audition::DevicePreview::supports(kind, builtin) {
            return None;
        }
        self.load_patch()
    }

    pub(super) fn load_patch(&self) -> Option<PresetPatch> {
        let patch = self.palette_patch()?;
        match &self.aurora {
            Some(tables) => patch.with_aurora_tables(tables.0.clone()),
            None => Some(patch),
        }
    }

    pub(super) fn parameter_commands(&self, device: DeviceId) -> Vec<Command> {
        self.params
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.kept.contains(index))
            .map(|(index, &value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect()
    }
}

/// A saved rack, Custom device or plug-in, as the command palette puts it on a track.
#[derive(Clone)]
pub(crate) struct PaletteDevice {
    identity: Arc<()>,
    pub(crate) name: String,
    pub(crate) device_label: String,
    pub(crate) stage: DeviceKind,
    /// The built-in kind, or -1 for a plug-in.
    pub(crate) builtin: i32,
    contents: Contents,
}

#[derive(Clone)]
enum Contents {
    Whole(WholeDevice),
    Plugin(Arc<ndms_plugins::PluginState>),
}

impl PartialEq for PaletteDevice {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }
}

impl PaletteDevice {
    pub(crate) fn plugin(&self) -> Option<ndms_plugins::PluginId> {
        match &self.contents {
            Contents::Plugin(state) => Some(state.plugin_id()),
            _ => None,
        }
    }

    /// Load the preset into the device at `index`, which already has the preset's kind.
    pub(crate) fn load(&self, track: TrackId, index: usize, existing: Option<DeviceId>) -> Command {
        match &self.contents {
            Contents::Whole(device) => device.command(PresetTarget::InPlace { track, index }),
            Contents::Plugin(state) => Command::ApplyHostedPreset {
                track,
                index: (self.stage == DeviceKind::Audio).then_some(index),
                existing,
                plugin_id: state.plugin_id(),
                plugin_name: self.device_label.clone(),
                preset_name: self.name.clone(),
                bytes: state.as_bytes().to_vec(),
            },
        }
    }

    /// Add the preset's device at `index`. A plug-in starts bypassed.
    pub(crate) fn insert(&self, track: TrackId, index: usize) -> Vec<Command> {
        let load = self.load(track, index, None);
        if self.plugin().is_some() {
            return vec![load];
        }
        let device = Command::InsertDevice {
            track,
            kind: self.stage,
            builtin_kind: self.builtin,
            index,
        };
        vec![device, load]
    }
}

struct Device<'a> {
    id: DeviceId,
    track: TrackId,
    index: usize,
    name: &'a str,
    family: Family,
    kind: i32,
    shared_count: Option<usize>,
    inline: Option<&'a [Value]>,
}

impl Device<'_> {
    fn rack_label(&self) -> Option<&'static str> {
        preset::rack_preset_label(self.family.kind(), self.kind)
    }

    fn is_custom(&self) -> bool {
        preset::is_custom(self.family.kind(), self.kind)
    }

    fn capture(&self, session: &ProjectSession, name: String) -> Result<Preset, String> {
        let mut preset = self.capture_parts(session, name)?;
        preset.find_missing_parts();
        Ok(preset)
    }

    fn capture_parts(&self, session: &ProjectSession, name: String) -> Result<Preset, String> {
        if self.rack_label().is_some() {
            if !preset::valid_preset_name(&name) {
                return Err("Invalid preset name.".into());
            }
            let rack = preset::capture_rack(session, self.track, self.family.kind(), self.index)
                .map_err(|error| format!("Could not save rack preset: {error}"))?;
            let mut preset = Preset::new(name, self.family, self.kind);
            preset.rack = Some(PortableRack(Arc::new(rack)));
            return Ok(preset);
        }
        if self.is_custom() {
            if !preset::valid_preset_name(&name) {
                return Err("Invalid preset name.".into());
            }
            let custom = CustomPreset::capture(session, self.track, self.family.kind(), self.index)
                .map_err(|error| format!("Could not save Custom preset: {error}"))?;
            let mut preset = Preset::new(name, self.family, self.kind);
            preset.custom = Some(PortableCustom(Arc::new(custom)));
            return Ok(preset);
        }
        let sampler = if self.family == Family::Sampler {
            let captured = preset::SamplerPreset::capture(session, self.track)
                .map_err(|error| format!("Could not save Sampler preset: {error}"))?;
            Some(PortableSampler {
                state: captured.state,
                source: captured.source.map(PortableSource),
            })
        } else {
            None
        };
        let mut params: Vec<f64> = if sampler.is_some() {
            Vec::new()
        } else if self.shared_count.is_some() {
            preset::capture(session, self.track, self.family.kind(), self.index)
                .map_err(|error| error.to_string())?
                .1
                .into_iter()
                .map(f64::from)
                .collect()
        } else {
            self.inline
                .ok_or("The selected device is no longer available.")?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .ok_or("Invalid device parameters")?
        };
        let twin = if self.family == Family::Instrument && self.kind == 18 {
            let doc = session.document();
            let track = session
                .track_index(self.track)
                .ok_or("The selected track is no longer available.")?;
            let instrument = &doc.manifest()["tracks"][track]["instrument"];
            let bank = TwinProgram::from_instrument(doc, instrument)
                .and_then(|program| program.preset_patterns())
                .map_err(|error| error.to_string())?;
            // Editor size belongs to the destination, independent of this sound.
            let view = ndms_instruments::twin_authoring::twin_parameter_index("view").unwrap();
            params[view] = 0.;
            Some(PortableTwinPatterns(bank))
        } else {
            None
        };
        let aurora = if self.family == Family::Instrument && self.kind == AURORA {
            let doc = session.document();
            let track = session
                .track_index(self.track)
                .ok_or("The selected track is no longer available.")?;
            let instrument = &doc.manifest()["tracks"][track]["instrument"];
            Some(PortableAuroraTables(
                aurora_authoring::capture_tables(doc, instrument)
                    .map_err(|error| error.to_string())?,
            ))
        } else {
            None
        };
        let grain = if self.family == Family::Instrument && self.kind == 10 {
            GrainSample::capture(session, self.track)
                .map_err(|error| format!("Could not save Grain preset: {error}"))?
                .map(|(sample, source)| PortableGrain::Embedded { sample, source })
        } else {
            None
        };
        let effect_state = if self.family == Family::Audio {
            let state = preset::capture_effect_state(session, self.track, self.index)
                .map_err(|error| format!("Could not save the effect state: {error}"))?;
            PortableState::new(state)
        } else {
            None
        };
        let mosaic = if self.family == Family::Instrument && self.kind == 17 {
            MosaicPreset::capture(session, self.track)
                .map_err(|error| format!("Could not save Mosaic preset: {error}"))?
                .map(|mosaic| PortableMosaic(Arc::new(mosaic)))
        } else {
            None
        };
        Ok(Preset {
            params,
            aurora,
            twin,
            grain,
            sampler,
            effect_state,
            mosaic,
            ..Preset::new(name, self.family, self.kind)
        })
    }

    fn commands(&self, preset: &Preset) -> Option<Vec<Command>> {
        if preset.plugin.is_some()
            || self.family != preset.family
            || i64::from(self.kind) != preset.kind
        {
            return None;
        }
        if preset.rack.is_some() || preset.custom.is_some() {
            return Some(vec![preset.device_command(PresetTarget::InPlace {
                track: self.track,
                index: self.index,
            })?]);
        }
        if self.family == Family::Sampler || self.shared_count == Some(preset.params.len()) {
            let patch = preset.audition_patch()?;
            return Some(vec![Command::ApplyDevicePreset {
                target: PresetTarget::InPlace {
                    track: self.track,
                    index: self.index,
                },
                patch,
                tag: None,
            }]);
        }
        self.inline
            .filter(|params| params.len() == preset.params.len())?;
        Some(preset.parameter_commands(self.id))
    }
}

fn mcp_device<'a>(session: &'a ProjectSession, save: &ndms_mcp::PresetSave) -> Option<Device<'a>> {
    devices(session, save.track).into_iter().find(|device| {
        device.family.kind() == save.kind
            && device.index == save.index
            && (device.shared_count.is_some()
                || device.rack_label().is_some()
                || device.is_custom()
                || device.family == Family::Sampler
                // Like Nota, a Strata preset holds the knobs and leaves its recorded layers.
                || (device.family == Family::Audio && device.kind == 15))
    })
}

struct Capture {
    stamp: Stamp,
    track: TrackId,
    device: DeviceId,
    name: String,
}

struct PendingApply {
    stamp: Stamp,
    commands: Vec<Command>,
    usage: Option<crate::palette::UserPresetId>,
}

pub(super) enum StorageAction {
    RevealPreset(Arc<()>),
    RevealFolder,
    Trash(Arc<()>),
    SystemTrash(Arc<()>),
    Restore(Arc<()>),
    /// Save a preset under the name of another one, which moves to Preset Trash.
    Replace {
        identity: Arc<()>,
        preset: Box<Preset>,
    },
}

enum PresetDialog {
    ConfirmReplace {
        identity: Arc<()>,
        preset: Box<Preset>,
    },
    ConfirmTrash {
        identity: Arc<()>,
        name: String,
    },
    Trash,
    ReplaceRack {
        name: String,
        destination: String,
        track_name: String,
        preview: Box<EditPreview>,
    },
}

#[derive(Default)]
pub(super) struct PresetState {
    known_plugins: plugin::KnownPlugins,
    target: Option<DeviceId>,
    active: Option<usize>,
    name: String,
    pub(super) query: String,
    apply: Option<PendingApply>,
    confirmed_replacement: Option<Box<EditPreview>>,
    applied_usage: Option<crate::palette::UserPresetId>,
    capture: Option<Capture>,
    reveal: Option<usize>,
    storage_action: Option<StorageAction>,
    dialog: Option<PresetDialog>,
}

impl PresetState {
    pub(super) fn theme_preview(&self) -> Self {
        Self {
            query: self.query.clone(),
            ..Self::default()
        }
    }

    pub(super) fn reset(&mut self) {
        self.target = None;
        self.apply = None;
        self.confirmed_replacement = None;
        self.applied_usage = None;
        self.capture = None;
        self.reveal = None;
        self.storage_action = None;
        self.dialog = None;
    }

    pub(super) fn take_usage(&mut self) -> Option<crate::palette::UserPresetId> {
        self.applied_usage.take()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        browser: &BrowserTarget<'_>,
        (presets, preset_trash): (&[Preset], &[Preset]),
        storage_available: bool,
        preview_rows: &mut super::audition::rows::Rows,
        menu: impl FnOnce(&mut Ui),
    ) {
        let tr = &Translation::shared(ui.ctx());
        let session = browser.session;
        let track = browser
            .selected_track
            .or(browser.master_selected.then_some(TrackId::MASTER));
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.query).id_salt("preset-search"),
            "Search presets",
            menu,
        );
        let available = track.map_or_else(Vec::new, |track| devices(session, track));
        if !available
            .iter()
            .any(|device| Some(device.id) == self.target)
        {
            self.target = available.first().map(|device| device.id);
        }
        let target = available
            .iter()
            .find(|device| Some(device.id) == self.target);
        results::controls(ui, "preset-capture-controls", |ui| {
            if available.is_empty() {
                ui.label(theme::secondary(tr.text(
                    "Select a track or the Master with a built-in effect, instrument or rack.",
                )));
            } else {
                egui::ComboBox::from_id_salt("preset-target")
                    .selected_text(target.map_or(tr.text("Select device"), |device| device.name))
                    .width((ui.available_width() - 8.0).max(0.0))
                    .show_ui(ui, |ui| {
                        for (index, device) in available.iter().enumerate() {
                            let label = format!(
                                "{}  {} · {}",
                                index + 1,
                                device.name,
                                device
                                    .rack_label()
                                    .unwrap_or_else(|| tr.text(device.family.label()))
                            );
                            ui.selectable_value(&mut self.target, Some(device.id), label);
                        }
                    });
            }
            let target = available
                .iter()
                .find(|device| Some(device.id) == self.target);
            ui.horizontal_wrapped(|ui| {
                crate::theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text(tr.text("Preset name"))
                        .char_limit(80)
                        .desired_width(110.0),
                );
                let name = self.name.trim();
                if ui
                    .add_enabled(
                        target.is_some() && !name.is_empty(),
                        theme::quiet_button(tr.text("Save preset")),
                    )
                    .clicked()
                    && let (Some(track), Some(device)) = (track, target)
                {
                    self.capture = Some(Capture {
                        stamp: session.stamp(),
                        track,
                        device: device.id,
                        name: name.to_owned(),
                    });
                }
                let trash = ui.add_enabled(
                    storage_available,
                    theme::quiet_button(tr.text("Preset Trash")),
                );
                if project_focus(ui, trash).clicked() {
                    self.dialog = Some(PresetDialog::Trash);
                }
            });
        });
        let target = available
            .iter()
            .find(|device| Some(device.id) == self.target);
        let query = normalize(&self.query);
        let query = query.trim();
        let mut tree = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        for (index, preset) in presets.iter().enumerate() {
            let category = preset.category();
            let device = preset.device_label();
            if query.is_empty()
                || [
                    category,
                    tr.text(category),
                    &device,
                    &preset.name,
                    preset.label(),
                ]
                .iter()
                .any(|label| normalize(label).contains(query))
            {
                tree.entry(category)
                    .or_default()
                    .entry(device)
                    .or_default()
                    .push((index, preset));
            }
        }
        let mut status = results::reserve_status(ui);
        let mut visible = 0;

        let mut list = egui::ScrollArea::vertical()
            .id_salt("preset-list")
            .min_scrolled_height(0.0)
            .max_height(results::height(ui));
        if tree.is_empty() || search.changed() {
            list = list.vertical_scroll_offset(0.0);
        }
        let reveal = self.reveal.take().filter(|wanted| {
            tree.values()
                .flat_map(BTreeMap::values)
                .flatten()
                .any(|(index, _)| index == wanted)
        });
        let mut revealed = false;
        list.show_viewport(ui, |ui, viewport| {
            if tree.is_empty() {
                let message = if query.is_empty() {
                    (
                        "No presets yet",
                        "Select a supported device, enter a preset name, then choose Save preset.",
                    )
                } else {
                    results::NO_MATCHES
                };
                results::empty(ui, viewport.height(), message);
            }
            let searching = !query.is_empty();
            let search_or_reveal = |levels: &[(_, &Preset)]| {
                (searching || levels.iter().any(|(index, _)| Some(*index) == reveal))
                    .then_some(true)
            };
            let row_id = ui.make_persistent_id("saved-preset-row");
            let mut reveal_folder = false;
            let mut show_preset = |ui: &mut Ui, index, preset: &Preset| {
                let label = &preset.name;
                let row = ui
                    .scope_builder(
                        egui::UiBuilder::new().id(row_id.with(Arc::as_ptr(&preset.identity))),
                        |ui| {
                            ui.add(
                                egui::Button::selectable(
                                    self.active == Some(index),
                                    theme::secondary(label),
                                )
                                .sense(egui::Sense::click_and_drag())
                                .truncate(),
                            )
                        },
                    )
                    .inner
                    .on_hover_text(label);
                if reveal == Some(index) {
                    row.scroll_to_me(Some(egui::Align::Center));
                    revealed = true;
                }
                if !browser.blocked && row.drag_started_by(egui::PointerButton::Primary) {
                    if let Some(source) = preset.plugin_source(browser) {
                        source.start(&row, session.stamp());
                    } else if let Some(device) = preset.whole_device() {
                        super::device_drop::Source::Whole(device).start(&row, session.stamp());
                    } else if let Some(patch) = preset.load_patch() {
                        super::device_drop::Source::User(patch, preset.name.clone())
                            .start(&row, session.stamp());
                    }
                }
                let row = project_focus(ui, row);
                row.context_menu(|ui| {
                    results::menu_header(ui, &preset.name, "Preset");
                    let reveal = reveal_label(tr, false);
                    if menu::item(ui, Glyph::Folder, &reveal, storage_available, "") {
                        self.storage_action =
                            Some(StorageAction::RevealPreset(preset.identity.clone()));
                    }
                    ui.separator();
                    if menu::danger(ui, tr.text("Delete preset…"), storage_available) {
                        self.confirm_trash(preset);
                    }
                });
                if row.clicked() {
                    self.active = Some(index);
                }
                if self.active != Some(index) {
                    preview_rows.record(&row, super::audition::rows::Item::Saved(index), false);
                    return;
                }
                if preset.plugin.is_some() {
                    let source = preset.plugin_source(browser);
                    let destination = super::device_drop::Target::preset_activation(
                        browser,
                        preset.family.kind(),
                    );
                    let mut apply = false;
                    ui.horizontal_wrapped(|ui| {
                        apply = ui
                            .add_enabled(
                                source.is_some() && destination.is_some(),
                                theme::primary_button(tr.text("Apply preset")),
                            )
                            .clicked();
                        let remove = ui.add_enabled(
                            storage_available,
                            theme::quiet_button(tr.text("Remove preset")),
                        );
                        if project_focus(ui, remove).clicked() {
                            self.confirm_trash(preset);
                        }
                    });
                    if source.is_none() {
                        ui.label(theme::secondary(tr.text(
                            "This preset needs a matching approved plug-in in the browser.",
                        )));
                    } else if destination.is_none() && !browser.blocked {
                        ui.label(theme::secondary(
                            tr.text("Select an unfrozen track for this effect."),
                        ));
                    }
                    preview_rows.record(
                        &row,
                        super::audition::rows::Item::Unavailable(
                            "Plug-in presets are unavailable for preview.",
                        ),
                        false,
                    );
                    if let (Some(source), Some(destination)) = (source, destination)
                        && (apply
                            || (!ui.input(|i| {
                                i.has_accesskit_action_request(
                                    row.id,
                                    egui::accesskit::Action::Click,
                                )
                            }) && preview_rows.activation(&row).is_some()))
                    {
                        source.queue(ui.ctx(), session.stamp(), destination);
                    }
                    return;
                }
                let mut play = false;
                let commands = target.and_then(|device| device.commands(preset));
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            commands.is_some(),
                            theme::primary_button(tr.text("Apply preset")),
                        )
                        .on_disabled_hover_text(tr.text("Select a matching device"))
                        .clicked()
                        && let (Some(commands), Some(device)) = (commands, target)
                    {
                        let usage = (preset.rack.is_none()
                            && preset.custom.is_none()
                            && preset::valid_preset_name(&preset.name))
                        .then(|| {
                            i32::try_from(preset.kind).ok().map(|kind| {
                                crate::palette::UserPresetId::new(
                                    preset.family.kind(),
                                    kind,
                                    &preset.name,
                                )
                            })
                        })
                        .flatten();
                        if let Some(PortableRack(rack)) = &preset.rack
                            && let Some((owner, node)) = owner_node(session, device.track)
                            && let Some(rack_type) = device.rack_label()
                            && let Ok(preview) = session.preview_rack_replacement(
                                session.stamp(),
                                device.id,
                                device.family.kind(),
                                device.kind,
                                rack,
                            )
                        {
                            let position = &(device.index + 1).to_string();
                            self.dialog = Some(PresetDialog::ReplaceRack {
                                name: preset.name.clone(),
                                destination: match owner {
                                    Some(track) => tr.format(
                                        "Track {0} · {1} at position {2}",
                                        &[&(track + 1).to_string(), rack_type, position],
                                    ),
                                    None => tr.format(
                                        "Master · {0} at position {1}",
                                        &[rack_type, position],
                                    ),
                                },
                                track_name: confirmation_track_name(&node["name"]),
                                preview: Box::new(preview),
                            });
                        } else {
                            self.apply = Some(PendingApply {
                                stamp: session.stamp(),
                                commands,
                                usage,
                            });
                        }
                    }
                    if preset.rack.is_some() || preset.custom.is_some() {
                        let (create, add) = if preset.rack.is_some() {
                            (tr.text("Create rack track"), tr.text("Add rack to track"))
                        } else {
                            (tr.text("Create track"), tr.text("Add to track"))
                        };
                        let master = track == Some(TrackId::MASTER);
                        let add = if master {
                            tr.text("Add rack to Master")
                        } else {
                            add
                        };
                        let placement = match preset.family {
                            Family::Instrument => Some((create, PresetTarget::NewTrack)),
                            // A Custom device on the Master needs a source review.
                            Family::Audio if master && preset.custom.is_some() => None,
                            Family::Audio => track.map(|track| (add, PresetTarget::Append(track))),
                            Family::Midi => track
                                .filter(|track| {
                                    session.track_index(*track).is_some_and(|index| {
                                        session.document().manifest()["tracks"][index]["type"] == 1
                                    })
                                })
                                .map(|track| (add, PresetTarget::Append(track))),
                            Family::Sampler => None,
                        };
                        if let Some((label, placement)) = placement
                            && ui.add(theme::quiet_button(label)).clicked()
                            && let Some(command) = preset.device_command(placement)
                        {
                            self.apply = Some(PendingApply {
                                stamp: session.stamp(),
                                commands: vec![command],
                                usage: None,
                            });
                        }
                    }
                    if preset.audition_patch().is_some() {
                        play = ui
                            .add(theme::quiet_button(tr.text("Audition preset")))
                            .on_hover_text(tr.text("Play this preset in the browser"))
                            .clicked();
                    }
                    let remove = ui.add_enabled(
                        storage_available,
                        theme::quiet_button(tr.text("Remove preset")),
                    );
                    if project_focus(ui, remove).clicked() {
                        self.confirm_trash(preset);
                    }
                });
                preview_rows.record(&row, super::audition::rows::Item::Saved(index), play);
                if row.clicked()
                    && !ui.input(|input| {
                        input.has_accesskit_action_request(row.id, egui::accesskit::Action::Click)
                    })
                    && let Some(destination) =
                        super::device_drop::Target::preset_activation(browser, preset.family.kind())
                    && let Some(patch) = preset.load_patch()
                    && preview_rows.activation(&row).is_some()
                {
                    super::device_drop::Source::User(patch, preset.name.clone()).queue(
                        ui.ctx(),
                        session.stamp(),
                        destination,
                    );
                }
            };
            ui.spacing_mut().indent = 12.0;
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().interact_size.y = 20.0;
            for (category, devices) in tree {
                visible += 1;
                let open = devices
                    .values()
                    .any(|rows| search_or_reveal(rows).is_some());
                let title = tr.text(category).into();
                let category_row = show_branch(ui, title, (category, searching), open, |ui| {
                    for (device, rows) in devices {
                        visible += 1;
                        let device_row = show_branch(
                            ui,
                            theme::secondary(&*device),
                            (category, &device, searching),
                            search_or_reveal(&rows).is_some(),
                            |ui| {
                                visible += rows.len();
                                for (index, preset) in rows {
                                    show_preset(ui, index, preset);
                                }
                            },
                        );
                        reveal_folder |= folder_menu(&device_row, storage_available);
                    }
                });
                reveal_folder |= folder_menu(&category_row, storage_available);
            }
            if reveal_folder {
                self.storage_action = Some(StorageAction::RevealFolder);
            }
        });
        results::count(ui, count_rect, visible, "Matching presets");
        results::status(&mut status, visible, ("{0} presets", "{0} preset"), None);
        self.reveal = reveal.filter(|_| !revealed);
        self.show_dialog(ui.ctx(), preset_trash, storage_available);
    }

    fn confirm_trash(&mut self, preset: &Preset) {
        self.dialog = Some(PresetDialog::ConfirmTrash {
            identity: preset.identity.clone(),
            name: preset.name.clone(),
        });
    }

    fn show_dialog(&mut self, ctx: &egui::Context, trash: &[Preset], available: bool) {
        let tr = &Translation::shared(ctx);
        if !available
            && !matches!(
                self.dialog,
                Some(PresetDialog::ReplaceRack { .. } | PresetDialog::ConfirmReplace { .. })
            )
        {
            self.dialog = None;
            return;
        }
        match &self.dialog {
            Some(PresetDialog::ReplaceRack {
                name,
                destination,
                track_name,
                ..
            }) => {
                let modal = egui::Modal::new("confirm-rack-preset".into()).show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.heading(tr.text("Replace rack contents?"));
                    ui.label(destination);
                    if !track_name.is_empty() {
                        ui.label(track_name);
                    }
                    ui.label(name);
                    ui.label(tr.text("This replaces the chains, their MIDI assignments and saved device state. Undo restores the previous rack."));
                    ui.label(tr.text("External plug-ins need approval again. Review each Custom effect and clear its bypass to enable it."));
                    ui.horizontal_wrapped(|ui| {
                        let cancel = ui.button(tr.text("Cancel"));
                        let confirm = ui.button(tr.text("Replace rack contents"));
                        (
                            project_focus(ui, cancel).clicked(),
                            project_focus(ui, confirm).clicked(),
                        )
                    })
                    .inner
                });
                let (cancel, confirm) = modal.inner;
                if confirm {
                    if let Some(PresetDialog::ReplaceRack { preview, .. }) = self.dialog.take() {
                        self.confirmed_replacement = Some(preview);
                    }
                } else if cancel || modal.should_close() {
                    self.dialog = None;
                }
            }
            Some(PresetDialog::ConfirmReplace { preset, .. }) => {
                let modal = egui::Modal::new("confirm-preset-replacement".into()).show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.heading(tr.text("Replace the saved preset?"));
                    ui.label(&preset.name);
                    ui.label(tr.text("A preset with this name exists. It moves to Preset Trash, and you can restore it from there."));
                    ui.horizontal_wrapped(|ui| {
                        let cancel = ui.button(tr.text("Cancel"));
                        let confirm = ui.button(tr.text("Replace preset"));
                        (
                            project_focus(ui, cancel).clicked(),
                            project_focus(ui, confirm).clicked(),
                        )
                    })
                    .inner
                });
                let (cancel, confirm) = modal.inner;
                if confirm {
                    if let Some(PresetDialog::ConfirmReplace { identity, preset }) =
                        self.dialog.take()
                    {
                        self.storage_action = Some(StorageAction::Replace { identity, preset });
                        self.name.clear();
                    }
                } else if cancel || modal.should_close() {
                    self.dialog = None;
                }
            }
            Some(PresetDialog::ConfirmTrash { identity, name }) => {
                let modal = egui::Modal::new("confirm-saved-preset-trash".into()).show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.heading(tr.text("Where should this preset go?"));
                    ui.label(name);
                    ui.label(tr.text("You can restore this preset from Preset Trash."));
                    let system = super::system_trash::SUPPORTED && {
                        ui.label(tr.text("System Trash moves the preset file to your computer’s trash. NDMS keeps a recovery entry in Preset Trash."));
                        let button = ui.button(tr.text("Move to System Trash"));
                        project_focus(ui, button).clicked()
                    };
                    let buttons = ui
                        .horizontal_wrapped(|ui| {
                            let cancel = ui.button(tr.text("Cancel"));
                            let confirm = ui.button(tr.text("Move to Preset Trash"));
                            (
                                project_focus(ui, cancel).clicked(),
                                project_focus(ui, confirm).clicked(),
                            )
                        })
                        .inner;
                    (buttons, system)
                });
                let ((cancel, confirm), system) = modal.inner;
                if system {
                    self.storage_action = Some(StorageAction::SystemTrash(identity.clone()));
                } else if confirm {
                    self.storage_action = Some(StorageAction::Trash(identity.clone()));
                }
                if system || confirm || cancel || modal.should_close() {
                    self.dialog = None;
                }
            }
            Some(PresetDialog::Trash) => {
                let modal = egui::Modal::new("saved-preset-trash".into()).show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.heading(tr.text("Preset Trash"));
                    if trash.is_empty() {
                        ui.label(tr.text("Preset Trash is empty."));
                    }
                    let restore = egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            let mut restore = None;
                            for preset in trash {
                                let label = tr.format("Restore {0}", &[&preset.name]);
                                let button = ui
                                    .push_id(Arc::as_ptr(&preset.identity), |ui| ui.button(label))
                                    .inner;
                                if project_focus(ui, button).clicked() {
                                    restore = Some(StorageAction::Restore(preset.identity.clone()));
                                }
                            }
                            restore
                        })
                        .inner;
                    let close = ui.button(tr.text("Close"));
                    (project_focus(ui, close).clicked(), restore)
                });
                if modal.inner.0 || modal.should_close() || modal.inner.1.is_some() {
                    self.dialog = None;
                }
                if let Some(restore) = modal.inner.1 {
                    self.storage_action = Some(restore);
                }
            }
            None => {}
        }
    }

    pub(super) fn clear_storage_selection(&mut self) {
        self.active = None;
        self.reveal = None;
    }

    pub(super) fn take_storage_action(&mut self) -> Option<StorageAction> {
        self.storage_action.take()
    }

    pub(super) fn pump(
        &mut self,
        session: &mut ProjectSession,
        presets: &mut Vec<Preset>,
    ) -> Result<(bool, bool), String> {
        let mut saved = false;
        if let Some(Capture {
            stamp,
            track,
            device,
            name,
        }) = self.capture.take()
        {
            if session.stamp() != stamp {
                return Err("The device changed before saving the preset.".into());
            }
            let devices = devices(session, track);
            let device = devices
                .iter()
                .find(|current| current.id == device)
                .ok_or("The selected device is no longer available.")?;
            let mut preset = device.capture(session, name)?;
            preset.name_plugins(self.known_plugins.approved());
            // Nota has one file for each name and overwrites it (PresetService.cs:261-270).
            if let Some(same) = presets
                .iter()
                .rfind(|other| files::same_name(&other.name, &preset.name))
            {
                self.dialog = Some(PresetDialog::ConfirmReplace {
                    identity: same.identity.clone(),
                    preset: Box::new(preset),
                });
            } else {
                self.active = Some(presets.len());
                self.reveal = self.active;
                presets.push(preset);
                self.name.clear();
                saved = true;
            }
        }
        if let Some(preview) = self.confirmed_replacement.take() {
            let stamp = preview.stamp();
            let now = session
                .commit_preview(*preview)
                .map_err(|error| format!("Could not apply preset: {error}"))?;
            self.applied_usage = None;
            return Ok((now != stamp, saved));
        }
        let Some(PendingApply {
            stamp,
            commands,
            usage,
        }) = self.apply.take()
        else {
            return Ok((false, saved));
        };
        let now = session
            .apply(stamp, &commands)
            .map_err(|error| format!("Could not apply preset: {error}"))?;
        self.applied_usage = usage;
        Ok((now != stamp, saved))
    }
}

impl StorageAction {
    pub(super) fn reveal_target(
        &self,
        preferences: &Preferences,
        path: &Path,
    ) -> Result<Option<(std::path::PathBuf, bool)>, String> {
        let selected = match self {
            Self::RevealPreset(identity) => Some(find_preset(&preferences.presets, identity)?),
            Self::RevealFolder => None,
            _ => return Ok(None),
        };
        let settings = preferences.revealable_path(path)?;
        let root = settings.parent().expect("settings directory");
        let store = ndms_scripts::LibraryDirectory::open(root, false).map_err(|e| e.to_string())?;
        let _lock = store.update_lock().map_err(|e| e.to_string())?;
        preferences.revealable_path(path)?;
        if let Some(index) = selected {
            let (dir, name, _) = preferences.presets[index]
                .checked_preset_file(&settings, false)
                .map_err(|e| e.to_string())?;
            return Ok(Some((dir.path().join(name), false)));
        }
        let folder = files::active_folder(root, &preferences.presets).map_err(|e| e.to_string())?;
        Ok(Some((folder, true)))
    }

    pub(super) fn move_preset(
        self,
        preferences: &mut Preferences,
        path: &Path,
    ) -> Result<String, String> {
        let (restore, identity, replacement) = match self {
            Self::Trash(identity) | Self::SystemTrash(identity) => (false, identity, None),
            Self::Restore(identity) => (true, identity, None),
            Self::Replace { identity, preset } => (false, identity, Some(preset)),
            _ => unreachable!("reveal action cannot move a preset"),
        };
        let source = if restore {
            &preferences.preset_trash
        } else {
            &preferences.presets
        };
        let index = find_preset(source, &identity)?;
        if unnumbered(&source[index].file_id) {
            preferences.save(path)?;
        }
        let aside = if let Some(replacement) = &replacement {
            let settings = preferences.revealable_path(path)?;
            let root = settings.parent().expect("settings directory");
            let previous = &preferences.presets[index];
            files::set_aside(root, preferences, previous, &replacement.name)
                .map_err(|error| error.to_string())?
        } else {
            None
        };
        let (source, destination) = if restore {
            (&mut preferences.preset_trash, &mut preferences.presets)
        } else {
            (&mut preferences.presets, &mut preferences.preset_trash)
        };
        let mut moved = source.remove(index);
        let original = moved.clone();
        if aside.is_some() {
            moved.file.replace(aside);
        }
        let old_position = moved.trash_position;
        let (insertion, new_name) = if restore {
            let insertion = old_position.map_or(destination.len(), |position| {
                let earlier = source
                    .iter()
                    .filter_map(|preset| preset.trash_position)
                    .filter(|&other| other < position)
                    .count();
                position.saturating_sub(earlier).min(destination.len())
            });
            moved.trash_position = None;
            (insertion, unique_restored_name(&moved.name, destination))
        } else {
            let mut occupied: Vec<_> = destination
                .iter()
                .filter_map(|preset| preset.trash_position)
                .collect();
            occupied.sort_unstable();
            let mut position = index;
            for other in occupied {
                if other > position {
                    break;
                }
                position += 1;
            }
            moved.trash_position = Some(position);
            (destination.len(), None)
        };
        if let Some(name) = new_name {
            moved.name = name;
        }
        destination.insert(insertion, moved);
        let after = if restore {
            &preferences.presets[insertion]
        } else {
            &preferences.preset_trash[insertion]
        };
        if let Err(error) = preferences.save_with_move(path, Some((&original, after, restore))) {
            let (source, destination) = if restore {
                (&mut preferences.preset_trash, &mut preferences.presets)
            } else {
                (&mut preferences.presets, &mut preferences.preset_trash)
            };
            destination.remove(insertion);
            source.insert(index, original);
            return Err(error);
        }
        let destination = if restore {
            &mut preferences.presets
        } else {
            &mut preferences.preset_trash
        };
        let moved = &mut destination[insertion];
        moved.identity = Arc::new(());
        if let Some(replacement) = replacement {
            let previous = moved.identity.clone();
            preferences.presets.insert(index, *replacement);
            if let Err(error) = preferences.save(path) {
                preferences.presets.remove(index);
                return Err(
                    match Self::Restore(previous).move_preset(preferences, path) {
                        Ok(_) => error,
                        Err(_) => format!("{error} The previous preset is in Preset Trash."),
                    },
                );
            }
            return Ok("Preset replaced. The previous one is in Preset Trash.".into());
        }
        Ok(if moved.name != original.name {
            format!("Saved preset restored as “{}”.", moved.name)
        } else if restore {
            "Saved preset restored.".into()
        } else {
            "Saved preset moved to Preset Trash.".into()
        })
    }
}

fn unique_restored_name(name: &str, active: &[Preset]) -> Option<String> {
    let normalized = normalize(name);
    if !active
        .iter()
        .any(|preset| normalize(&preset.name) == normalized)
    {
        return None;
    }
    let taken: BTreeSet<_> = active
        .iter()
        .map(|preset| normalize(&preset.name))
        .collect();
    let local_only = !preset::valid_preset_name(name);
    for copy in 1..=taken.len() + 1 {
        let suffix = if copy == 1 {
            " (restored)".to_owned()
        } else {
            format!(" (restored {copy})")
        };
        let prefix = if local_only {
            if name.trim().is_empty() { "." } else { name }
        } else {
            let prefix = name[..name.floor_char_boundary(120 - suffix.len())].trim_end();
            if prefix.is_empty() { "Preset" } else { prefix }
        };
        let candidate = format!("{prefix}{suffix}");
        if !taken.contains(&normalize(&candidate)) {
            return Some(candidate);
        }
    }
    unreachable!("each suffix yields a distinct normalized name")
}

fn find_preset(presets: &[Preset], identity: &Arc<()>) -> Result<usize, String> {
    presets
        .iter()
        .position(|preset| Arc::ptr_eq(&preset.identity, identity))
        .ok_or_else(|| "The saved preset changed. Select it again.".to_owned())
}

fn reveal_label(tr: &Translation, folder: bool) -> String {
    let manager = tr.text(crate::file_reveal::manager_name());
    let pattern = if cfg!(target_os = "macos") {
        "Reveal {0} in {1}"
    } else {
        "Show {0} in {1}"
    };
    let target = if folder {
        "presets folder"
    } else {
        "preset file"
    };
    tr.format(pattern, &[tr.text(target), manager])
}

fn folder_menu(row: &egui::Response, available: bool) -> bool {
    let mut show_folder = false;
    row.context_menu(|ui| {
        let tr = &Translation::shared(ui.ctx());
        if ui
            .add_enabled(available, egui::Button::new(reveal_label(tr, true)))
            .clicked()
        {
            show_folder = true;
            ui.close();
        }
    });
    show_folder
}

fn show_branch(
    ui: &mut Ui,
    label: egui::RichText,
    id: impl Hash,
    force_open: bool,
    body: impl FnOnce(&mut Ui),
) -> egui::Response {
    let width =
        (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(0.0);
    let name = label.text().to_owned();
    let title = egui::WidgetText::from(label).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width,
        egui::TextStyle::Button,
    );
    let branch = egui::CollapsingHeader::new(title)
        .id_salt(id)
        .default_open(true)
        .open(force_open.then_some(true))
        .show(ui, body);
    let header = crate::workspace_ui::project_focus(ui, branch.header_response);
    let expanded = egui::collapsing_header::CollapsingState::load(ui.ctx(), header.id)
        .is_some_and(|state| state.is_open());
    ui.ctx()
        .accesskit_node_builder(header.id, |node| node.set_expanded(expanded));
    header.on_hover_text(name)
}

fn confirmation_track_name(name: &Value) -> String {
    name.as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(120)
        .map(|ch| match ch {
            ch if ch.is_control() => '�',
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '�',
            ch => ch,
        })
        .collect()
}

/// The index of a track, or none for the Master, and its project node.
fn owner_node(session: &ProjectSession, track: TrackId) -> Option<(Option<usize>, &Value)> {
    let manifest = session.document().manifest();
    if track == TrackId::MASTER {
        return Some((None, &manifest["master"]));
    }
    let index = session.track_index(track)?;
    Some((Some(index), &manifest["tracks"][index]))
}

fn devices(session: &ProjectSession, track: TrackId) -> Vec<Device<'_>> {
    let Some((_, value)) = owner_node(session, track) else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for (family, field, kind_key) in [
        (Family::Audio, "devices", "builtinKind"),
        (Family::Midi, "midiEffects", "kind"),
    ] {
        if let Some(items) = value[field].as_array() {
            for (index, item) in items.iter().enumerate() {
                let Some(kind) = item[kind_key]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok())
                    .filter(|kind| *kind >= 0)
                else {
                    continue;
                };
                if !item["pluginId"].is_null() {
                    continue;
                }
                let registered_name = match family {
                    Family::Audio => u32::try_from(kind).ok().and_then(ndms_effects::builtin_id),
                    Family::Midi => usize::try_from(kind)
                        .ok()
                        .and_then(|kind| ndms_midi_effects::MidiEffectKind::ALL.get(kind))
                        .map(|kind| kind.slug()),
                    _ => None,
                };
                let registered_name = preset::rack_preset_label(family.kind(), kind)
                    .or(registered_name)
                    .or(preset::is_custom(family.kind(), kind).then_some("Custom"));
                let Some(registered_name) = registered_name else {
                    continue;
                };
                if track == TrackId::MASTER && preset::is_custom(family.kind(), kind) {
                    continue;
                }
                let name = item["name"].as_str().unwrap_or(registered_name);
                if let Some(device) =
                    device(session, track, index, family, kind, name, &item["params"])
                {
                    devices.push(device);
                }
            }
        }
    }
    let instrument = &value["instrument"];
    let kind = instrument["kind"].as_i64();
    if let Some((kind, name)) = kind
        .and_then(|kind| i32::try_from(kind).ok())
        .and_then(|kind| {
            preset::rack_preset_label(DeviceKind::Instrument, kind).map(|name| (kind, name))
        })
        && instrument["pluginId"].is_null()
    {
        if let Some(device) = device(
            session,
            track,
            0,
            Family::Instrument,
            kind,
            name,
            &Value::Null,
        ) {
            devices.push(device);
        }
    } else if kind == Some(1) && instrument["pluginId"].is_null() {
        if let Some(device) = device(
            session,
            track,
            0,
            Family::Sampler,
            1,
            "Sampler",
            &Value::Null,
        ) {
            devices.push(device);
        }
    } else if kind == Some(20) && instrument["pluginId"].is_null() {
        let name = instrument["name"].as_str().unwrap_or("Custom");
        devices.extend(device(
            session,
            track,
            0,
            Family::Instrument,
            20,
            name,
            &Value::Null,
        ));
    } else if let Ok((kind, count)) =
        preset::capture_target(session, track, DeviceKind::Instrument, 0)
        && let Some(registration) = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
        && let Some(id) = session.device_id(track, DeviceKind::Instrument, 0)
    {
        devices.push(Device {
            id,
            track,
            index: 0,
            name: registration.slug,
            family: Family::Instrument,
            kind,
            shared_count: Some(count),
            inline: None,
        });
    }
    devices
}

fn device<'a>(
    session: &ProjectSession,
    track: TrackId,
    index: usize,
    family: Family,
    kind: i32,
    name: &'a str,
    params: &'a Value,
) -> Option<Device<'a>> {
    let id = session.device_id(track, family.kind(), index)?;
    let inline = params
        .as_array()
        .filter(|params| !params.is_empty() && params.iter().all(Value::is_number))
        .map(Vec::as_slice);
    let shared_count = preset::capture_target(session, track, family.kind(), index)
        .ok()
        .map(|(_, count)| count);
    if family != Family::Sampler
        && preset::rack_preset_label(family.kind(), kind).is_none()
        && !preset::is_custom(family.kind(), kind)
        && inline.is_none()
        && shared_count.is_none()
    {
        return None;
    }
    Some(Device {
        id,
        track,
        index,
        name,
        family,
        kind,
        shared_count,
        inline,
    })
}

#[cfg(test)]
impl super::BrowserState {
    pub(crate) fn queue_preset_trash(&mut self, index: usize) {
        self.presets.storage_action = Some(StorageAction::Trash(
            self.preferences.presets[index].identity.clone(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    #[test]
    fn grain_browser_preset_recalls_the_source_and_controls_in_one_edit() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let patch = |name: &str| {
            preset::factory_catalog()
                .iter()
                .find(|p| p.id == name)
                .unwrap()
                .patch(true)
                .unwrap()
        };
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::NewTrack,
                    patch: patch("grain/Bit Rain"),
                    tag: None,
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.666,
                }],
            )
            .unwrap();
        let saved = devices(&session, track)
            .pop()
            .unwrap()
            .capture(&session, "Custom Bits".into())
            .unwrap();
        let bytes = serde_json::to_vec(&saved).unwrap();
        let saved = serde_json::from_slice::<Preset>(&bytes).unwrap();
        assert!(saved.mcp_publication().is_none());
        assert_eq!(
            saved.audition_patch().unwrap().grain_source,
            Some(GrainSource::Bits)
        );
        assert_eq!(
            saved.palette_patch().unwrap(),
            saved.audition_patch().unwrap()
        );
        let read = |session: &ProjectSession| {
            (
                session
                    .sample_instrument_info(track, ndms_session::SampleInstrumentKind::Grain)
                    .unwrap()
                    .unwrap(),
                preset::capture(session, track, DeviceKind::Instrument, 0)
                    .unwrap()
                    .1,
            )
        };
        let before = read(&session);
        assert_eq!(before.1[0], 0.666);
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: patch("grain/Warm Ensemble"),
                    tag: None,
                }],
            )
            .unwrap();
        let replaced = read(&session);
        assert_ne!(before.0.sample_id, replaced.0.sample_id);
        let commands = devices(&session, track)
            .pop()
            .unwrap()
            .commands(&saved)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(read(&session), before);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&session), replaced);
        session.redo(session.stamp()).unwrap();
        assert_eq!(read(&session), before);
        let mut invalid = saved;
        invalid.kind = i64::from(AURORA);
        assert!(invalid.audition_patch().is_none());
    }

    #[test]
    fn aurora_browser_preset_restores_both_waveforms_and_parameters_in_one_edit() {
        use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, read_previews};
        use std::sync::Arc;

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 5 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let table = |name: &str, sign: f32| {
            let samples = (0..2048)
                .map(|index| if index < 1024 { sign } else { -sign })
                .collect();
            TableEdit::Install(Arc::new(
                ImportedTable::new(name.into(), samples, 1, false, false).unwrap(),
            ))
        };
        session
            .apply(
                session.stamp(),
                &[
                    Command::EditAuroraWavetable {
                        device,
                        osc: 0,
                        edit: table("First", 0.5),
                    },
                    Command::EditAuroraWavetable {
                        device,
                        osc: 1,
                        edit: table("Second", -1.0),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value: 0.75,
                    },
                ],
            )
            .unwrap();

        let saved = devices(&session, track)
            .pop()
            .unwrap()
            .capture(&session, "Two Tables".into())
            .unwrap();
        let saved = serde_json::from_slice::<Preset>(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(saved.mcp_publication().is_none());
        session
            .apply(
                session.stamp(),
                &[
                    Command::EditAuroraWavetable {
                        device,
                        osc: 0,
                        edit: TableEdit::Clear,
                    },
                    Command::EditAuroraWavetable {
                        device,
                        osc: 1,
                        edit: TableEdit::UseCustom(false),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value: 0.25,
                    },
                ],
            )
            .unwrap();
        let commands = devices(&session, track)
            .pop()
            .unwrap()
            .commands(&saved)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();

        let read = |session: &ProjectSession| {
            let doc = session.document();
            let instrument = &doc.manifest()["tracks"][0]["instrument"];
            (
                read_previews(doc, instrument).unwrap(),
                ndms_instruments::read_parameter_values(doc, instrument).unwrap()[1],
            )
        };
        let ([first, second], position) = read(&session);
        assert_eq!(
            (&*first.name, first.plots(0)[0][0], first.active),
            ("First", 0.5, true)
        );
        assert_eq!(
            (&*second.name, second.plots(0)[0][0], second.active),
            ("Second", -1.0, true)
        );
        assert_eq!(position, 0.75);
        session.undo(session.stamp()).unwrap();
        let ([first, second], position) = read(&session);
        assert_eq!(first.frames, 0);
        assert!(!second.active);
        assert_eq!(position, 0.25);
    }

    #[test]
    fn mcp_preset_store_operator_capture_applies_in_the_browser() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 9 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let change = |session: &mut ProjectSession, value| {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value,
                    }],
                )
                .unwrap();
        };
        change(&mut session, 0.25);
        let saved = Preset::mcp_capture(
            &session,
            &ndms_mcp::PresetSave {
                track,
                kind: DeviceKind::Instrument,
                index: 0,
                display_name: "Synthetic Operator".into(),
            },
            &[],
        )
        .unwrap();
        change(&mut session, 0.75);
        let commands = devices(&session, track)
            .into_iter()
            .next()
            .unwrap()
            .commands(&saved)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            preset::capture(&session, track, DeviceKind::Instrument, 0)
                .unwrap()
                .1[1],
            0.25
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            preset::capture(&session, track, DeviceKind::Instrument, 0)
                .unwrap()
                .1[1],
            0.75
        );
    }

    #[test]
    fn mcp_preset_store_browser_apply_preserves_editor_controls() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 0,
                    index: 0,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let params = ndms_effects::builtin_parameters(0).unwrap();
        let view = params
            .iter()
            .position(|control| {
                control.flags & ndms_effects::ParameterInfo::EDITOR_VIEW != 0
                    && control.default != control.maximum
            })
            .unwrap();
        let save = Preset::mcp_capture(
            &session,
            &ndms_mcp::PresetSave {
                track,
                kind: DeviceKind::Audio,
                index: 0,
                display_name: "Synthetic effect".into(),
            },
            &[],
        )
        .unwrap();
        let sound = 0;
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetDeviceParameter {
                        device,
                        index: sound,
                        value: f64::from(params[sound].maximum),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: view,
                        value: f64::from(params[view].maximum),
                    },
                ],
            )
            .unwrap();
        let commands = devices(&session, track)
            .into_iter()
            .next()
            .unwrap()
            .commands(&save)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        let values = preset::capture(&session, track, DeviceKind::Audio, 0)
            .unwrap()
            .1;
        assert_eq!(values[sound], params[sound].default);
        assert_eq!(values[view], params[view].maximum);
    }

    #[test]
    fn preset_changes_matching_device_in_one_undo_step() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 0,
                    index: 0,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest()["tracks"][0]["devices"][0]["params"].clone();
        let mut state = PresetState {
            apply: Some(PendingApply {
                stamp: session.stamp(),
                commands: vec![Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.75,
                }],
                usage: None,
            }),
            ..Default::default()
        };
        assert!(state.pump(&mut session, &mut Vec::new()).unwrap().0);
        assert_ne!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"],
            before
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"],
            before
        );
    }
}

#[cfg(test)]
mod grain_tests;

#[cfg(test)]
mod master_tests;

#[cfg(test)]
mod rack_tests;

#[cfg(test)]
mod storage_tests;

#[cfg(test)]
mod mcp_tests;

#[cfg(test)]
mod sampler_tests;

#[cfg(test)]
mod twin_tests;

#[cfg(test)]
mod state_tests;

#[cfg(test)]
mod nota_tests;

#[cfg(test)]
mod save_tests;
