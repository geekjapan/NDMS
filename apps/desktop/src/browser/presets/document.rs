// SPDX-License-Identifier: AGPL-3.0-only
// The file format follows Nota PresetModel.cs and PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Preset files that Nota can also read. Device state uses the same fields in both programs.

use ndms_custom::ProgramDigest;
use ndms_effects::EqAnnotations;
use ndms_instruments::map_mosaic_files;
use ndms_session::preset::{CustomPreset, MosaicPreset};

use super::plugin::OwnPlugin;
use super::*;

mod read;
mod samples;
mod write;

pub(super) const EXTENSION: &str = "notapreset";

/// PresetModel.cs:13-122. A missing member has the default of its C# property. `null` is an
/// error for a number and an empty value for the rest.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct Document {
    format_version: i32,
    #[serde(deserialize_with = "nullable")]
    display_name: String,
    #[serde(rename = "Type", deserialize_with = "nullable")]
    device_type: String,
    #[serde(deserialize_with = "nullable")]
    device_name: String,
    builtin_kind: i32,
    #[serde(deserialize_with = "nullable")]
    params: Vec<f32>,
    named_params: Option<BTreeMap<String, f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grain_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grain_sample: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grain_root_note: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rack_grain_samples: Option<Vec<RackGrain>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mosaic_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mosaic_program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aurora_tables: Option<Vec<AuroraTable>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    band_text: Option<Vec<BandText>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sampler_source: Option<SamplerPcm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_scripts: Option<BTreeMap<String, Option<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_samples: Option<BTreeMap<String, Option<String>>>,
    #[serde(deserialize_with = "nullable")]
    plugin_id: String,
    #[serde(deserialize_with = "nullable")]
    state_base64: String,
    /// Nota keeps members that it does not know, and ignores them. Its racks have no bypass.
    #[serde(
        rename = "NdmsBypassed",
        deserialize_with = "flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    bypassed: bool,
    #[serde(
        rename = "NdmsPlugins",
        deserialize_with = "own_plugins",
        skip_serializing_if = "Vec::is_empty"
    )]
    own_plugins: Vec<OwnPlugin>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            format_version: 1,
            display_name: String::new(),
            device_type: String::new(),
            device_name: String::new(),
            builtin_kind: -1,
            params: Vec::new(),
            named_params: None,
            grain_source: None,
            grain_sample: None,
            grain_root_note: None,
            rack_grain_samples: None,
            mosaic_source: None,
            mosaic_program: None,
            aurora_tables: None,
            band_text: None,
            sampler_source: None,
            custom_scripts: None,
            custom_samples: None,
            plugin_id: String::new(),
            state_base64: String::new(),
            bypassed: false,
            own_plugins: Vec::new(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
struct BandText {
    band: i32,
    #[serde(deserialize_with = "nullable")]
    label: String,
    #[serde(deserialize_with = "nullable")]
    note: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
struct RackGrain {
    device_index: i32,
    chain: i32,
    #[serde(deserialize_with = "nullable")]
    sample: String,
    root_note: i32,
    /// The factory sample that the audio came from. Nota ignores it.
    #[serde(
        rename = "NdmsSource",
        deserialize_with = "name",
        skip_serializing_if = "Option::is_none"
    )]
    source: Option<String>,
}

impl Default for RackGrain {
    fn default() -> Self {
        Self {
            device_index: -1,
            chain: 0,
            sample: String::new(),
            root_note: 60,
            source: None,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
struct AuroraTable {
    osc: i32,
    #[serde(deserialize_with = "nullable")]
    name: String,
    origin: i32,
    frames: i32,
    use_custom: bool,
    #[serde(deserialize_with = "nullable")]
    data: String,
}

impl Default for AuroraTable {
    fn default() -> Self {
        Self {
            osc: 0,
            name: String::new(),
            origin: 0,
            frames: 0,
            use_custom: true,
            data: String::new(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", default)]
struct SamplerPcm {
    #[serde(deserialize_with = "nullable")]
    name: String,
    root_note: i32,
    sample_rate: i32,
    channels: i32,
    #[serde(deserialize_with = "nullable")]
    pcm_base64: String,
}

fn nullable<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// Members that only NDMS writes. Another program may use the name for something else.
fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(deserializer)? == Value::Bool(true))
}

fn name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(name) => Some(name),
        _ => None,
    })
}

fn own_plugins<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<OwnPlugin>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

fn sample_name(wav: &[u8]) -> String {
    format!("{}.wav", ProgramDigest::of(wav))
}

/// Compare files without the folder of their samples, and without the copies that NDMS adds for
/// itself: they say the same as Nota's members. The names of samples are content digests.
pub(super) fn comparable(text: &str) -> serde_json::Result<Value> {
    fn without_folder(value: &mut Value) {
        if let Some(path) = value.as_str() {
            *value = samples::file_name(path).into();
        }
    }
    fn program(text: &str) -> Result<String, ndms_session::SessionError> {
        map_mosaic_files(text, |file| {
            Ok(Some(samples::file_name(&file.reference).to_owned()))
        })
    }
    let mut value: Value = serde_json::from_str(text)?;
    if let Some(members) = value.as_object_mut() {
        members.remove("NdmsPlugins");
    }
    if let Some(text) = value["MosaicProgram"].as_str()
        && let Ok(names) = program(text)
    {
        value["MosaicProgram"] = names.into();
    }
    if value.get("GrainSample").is_some() {
        without_folder(&mut value["GrainSample"]);
    }
    if let Some(rows) = value
        .get_mut("RackGrainSamples")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            if row.get("Sample").is_some() {
                without_folder(&mut row["Sample"]);
            }
        }
    }
    if value["Type"] == "builtin-instrument"
        && let Some(kind) = value["BuiltinKind"].as_i64().filter(|k| matches!(k, 3 | 4))
        && let Some(state) = value["StateBase64"].as_str()
        && let Ok(state) = STANDARD.decode(state)
        && let Ok(state) =
            RackPreset::map_mosaic(DeviceKind::Instrument, kind as i32, &state, &mut program)
    {
        value["StateBase64"] = STANDARD.encode(state).into();
    }
    Ok(value)
}
