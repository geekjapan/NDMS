// SPDX-License-Identifier: AGPL-3.0-only
// The file format follows Nota PresetModel.cs and PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Preset files that Nota can also read. Device state uses the same fields in both programs.

use std::{ffi::OsStr, io, path::PathBuf};

use ndms_custom::ProgramDigest;
use ndms_effects::EqAnnotations;
use ndms_import::{ImportError, decode_import};
use ndms_mcp::{mosaic_escape, mosaic_unescape};
use ndms_scripts::LibraryDirectory;
use ndms_session::preset::{CustomPreset, MosaicPreset};

use super::*;
use crate::custom_devices::{open_regular, read_bounded};

pub(super) const EXTENSION: &str = "notapreset";
const BUNDLED: &str = ndms_instruments::MOSAIC_SAMPLE_PREFIX;
const FILE_LIMIT: usize = 2 * ndms_project::MAX_STATE_BYTES;
/// Fields for devices whose files NDMS does not read yet.
const UNREAD: [&str; 6] = [
    "GrainSource",
    "GrainSample",
    "RackGrainSamples",
    "MosaicSource",
    "AuroraTables",
    "SamplerSource",
];

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Document {
    #[serde(default = "first_version")]
    format_version: u32,
    #[serde(default)]
    display_name: String,
    #[serde(default, rename = "Type")]
    device_type: String,
    #[serde(default)]
    device_name: String,
    #[serde(default = "no_kind")]
    builtin_kind: i32,
    #[serde(default)]
    params: Vec<f32>,
    #[serde(default)]
    named_params: Option<BTreeMap<String, f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mosaic_program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    band_text: Option<Vec<BandText>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_scripts: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_samples: Option<BTreeMap<String, String>>,
    #[serde(default)]
    plugin_id: String,
    #[serde(default)]
    state_base64: String,
    #[serde(flatten, skip_serializing)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct BandText {
    band: i64,
    #[serde(default)]
    label: String,
    #[serde(default)]
    note: String,
}

fn first_version() -> u32 {
    1
}

fn no_kind() -> i32 {
    -1
}

fn device_name(kind: DeviceKind, builtin: i32) -> &'static str {
    match (kind, builtin) {
        (DeviceKind::Audio, 0) => "Nota EQ-8",
        (DeviceKind::Audio, 13) => "Nota Dynamic EQ-8",
        (DeviceKind::Audio, 29) => "Nota Fusion",
        (DeviceKind::Instrument, 12) => "Nota Rhythm",
        (DeviceKind::Instrument, 17) => "Nota Mosaic",
        _ => "Custom",
    }
}

fn sample_name(wav: &[u8]) -> String {
    format!("{}.wav", ProgramDigest::of(wav))
}

/// Replace the reference of every `file` record.
fn map_files<E>(
    program: &str,
    mut map: impl FnMut(&str, bool) -> Result<String, E>,
) -> Result<String, E> {
    let mut mapped = String::with_capacity(program.len());
    for line in program.lines() {
        let mut fields = line.split_ascii_whitespace();
        match (fields.next(), fields.next()) {
            (Some("file"), Some(reference)) => {
                mapped.push_str("file ");
                mapped.push_str(&map(reference, fields.next().is_some())?);
            }
            _ => mapped.push_str(line),
        }
        mapped.push('\n');
    }
    Ok(mapped)
}

/// Compare files without the folder of their samples. The names are content digests.
pub(super) fn comparable(text: &str) -> serde_json::Result<Value> {
    let mut value: Value = serde_json::from_str(text)?;
    if let Some(program) = value["MosaicProgram"].as_str() {
        let names = map_files(program, |reference, _| {
            let name = reference.rsplit(['/', '\\']).next().unwrap_or_default();
            Ok::<_, std::convert::Infallible>(name.to_owned())
        });
        let Ok(names) = names;
        value["MosaicProgram"] = names.into();
    }
    Ok(value)
}

/// Keep exactly the text Nota would keep (SlotAnnotationState::cleanText).
fn clean_text(text: &str, limit: usize, multiline: bool) -> String {
    let text: String = text
        .chars()
        .filter_map(|ch| match ch {
            '\n' if multiline => Some('\n'),
            '\t' | '\n' => Some(' '),
            '\0'..='\u{1f}' | '\u{7f}' => None,
            _ => Some(ch),
        })
        .take(limit)
        .collect();
    let trimmed = text.trim_matches([' ', '\n']);
    if multiline && !trimmed.is_empty() {
        text
    } else {
        trimmed.to_owned()
    }
}

fn band_state(rows: &[BandText]) -> Result<Vec<u8>, String> {
    let mut state = Vec::new();
    for band in 0..8 {
        let Some(row) = rows.iter().find(|row| row.band == band as i64 + 1) else {
            continue;
        };
        let label = clean_text(&row.label, EqAnnotations::LABEL_LIMIT, false);
        let note = clean_text(&row.note, 2000, true);
        let next = EqAnnotations::parse(Some(&state))
            .and_then(|text| text.with_text(band, Some(&label), Some(&note)))
            .map_err(|error| error.to_string())?;
        state = next.unwrap_or(state);
    }
    Ok(state)
}

/// Read the samples that the program names. Nota plays the zones that it can and counts the others
/// (PresetService.cs LoadMosaicProgram), so refuse only a preset that has no sample left.
fn read_samples(program: &str) -> Result<MosaicPreset, String> {
    let mut samples = Vec::new();
    let mut slots = BTreeMap::new();
    let mut files = Vec::new();
    let mut missing = None;
    let mut remaining = ndms_project::MAX_STATE_BYTES;
    map_files(program, |reference, soundfont| {
        let path = mosaic_unescape(reference)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && !soundfont)
            .ok_or(
                "This Mosaic preset uses a SoundFont or an installed sample pack. Import that first.",
            )?;
        if let Some(slot) = slots.get(&path) {
            files.push(*slot);
            return Ok(String::new());
        }
        const LIMIT: &str = "This Mosaic preset exceeds the sample size limit.";
        let sample = open_regular(&path)
            .map_err(ImportError::from)
            .and_then(|file| {
                if !file.metadata()?.is_file() {
                    return Err(ImportError::Unsupported("not a file"));
                }
                decode_import(file, remaining / 8)
            });
        let slot = match sample {
            Ok((audio, channels)) => {
                let size = audio.frames.len() * 8 + 44;
                remaining = remaining.checked_sub(size).ok_or(LIMIT)?;
                let mut wav = Vec::new();
                audio
                    .write_wav_to(&mut wav, channels)
                    .map_err(|error| error.to_string())?;
                samples.push(wav);
                Some(samples.len() - 1)
            }
            Err(ImportError::TooLarge) => return Err(LIMIT.into()),
            Err(error) => {
                missing.get_or_insert_with(|| {
                    format!(
                        "Could not read the Mosaic sample {}: {error}",
                        path.display()
                    )
                });
                None
            }
        };
        files.push(slot);
        slots.insert(path, slot);
        Ok::<_, String>(String::new())
    })?;
    if let Some(missing) = missing.filter(|_| samples.is_empty()) {
        return Err(missing);
    }
    let program = ndms_instruments::mosaic_program_with_samples(program, &files);
    Ok(MosaicPreset { program, samples })
}

impl Document {
    fn state(&self) -> Result<Vec<u8>, String> {
        STANDARD
            .decode(&self.state_base64)
            .map_err(|_| "The preset's device state is damaged.".to_owned())
    }

    fn custom(&self, kind: DeviceKind) -> Result<CustomPreset, String> {
        let state = self.state()?;
        let scripts = self.custom_scripts.clone().unwrap_or_default();
        if state.is_empty() || scripts.is_empty() {
            return Err(
                "This preset holds no script. Nota leaves it out for Custom audio effects.".into(),
            );
        }
        // Damaged samples stay missing, as in Nota.
        let samples = self.custom_samples.iter().flatten();
        let samples = samples
            .filter_map(|(name, wav)| Some((name.clone(), STANDARD.decode(wav).ok()?)))
            .collect();
        let custom = CustomPreset {
            state,
            scripts,
            samples,
        };
        custom.check(kind).map_err(|error| error.to_string())?;
        Ok(custom)
    }

    fn preset(self, fallback: &str) -> Result<Preset, String> {
        const UNSUPPORTED: &str = "NDMS cannot import this type of Nota preset yet.";
        if self.format_version != 1 {
            return Err("This preset needs a newer version of NDMS.".into());
        }
        let family = match self.device_type.as_str() {
            "builtin-effect" => Family::Audio,
            "builtin-midi-effect" => Family::Midi,
            "builtin-instrument" => Family::Instrument,
            _ => return Err(UNSUPPORTED.into()),
        };
        let (kind, builtin) = (family.kind(), self.builtin_kind);
        let custom = preset::is_custom(kind, builtin);
        let readable = match kind {
            DeviceKind::Audio => builtin != 5,
            DeviceKind::Midi => custom,
            DeviceKind::Instrument => custom || matches!(builtin, 0 | 2 | 6..=9 | 11..=17),
        };
        if !readable || UNREAD.iter().any(|field| self.extra.contains_key(*field)) {
            return Err(UNSUPPORTED.into());
        }
        let name = if self.display_name.trim().is_empty() {
            fallback
        } else {
            &self.display_name
        };
        if !preset::valid_preset_name(name) {
            return Err("Invalid preset name.".into());
        }
        let mut preset = Preset::new(name.into(), family, builtin);
        if custom {
            preset.custom = Some(PortableCustom(Arc::new(self.custom(kind)?)));
            return Ok(preset);
        }
        let named = self
            .named_params
            .as_ref()
            .ok_or("This preset is from an old version of Nota. Save it again there first.")?;
        if named.values().any(|value| !value.is_finite()) {
            return Err("The preset has invalid parameter values.".into());
        }
        let patch = PresetPatch::factory(kind, builtin, named, true).ok_or(UNSUPPORTED)?;
        let defaults = kind
            .builtin_parameter_defaults(builtin)
            .ok_or(UNSUPPORTED)?;
        preset.params = patch
            .values
            .iter()
            .zip(defaults)
            .map(|(value, default)| value.map_or(default, f64::from))
            .collect();
        let state = match (kind, builtin) {
            (DeviceKind::Audio, 0 | 13) => band_state(self.band_text.as_deref().unwrap_or(&[]))?,
            (DeviceKind::Audio, 29) => self.state()?,
            _ => Vec::new(),
        };
        preset.effect_state = PortableState::new(state.into());
        if builtin == 17 && kind == DeviceKind::Instrument {
            let program = self.mosaic_program.as_deref().unwrap_or_default();
            if !program.is_empty() {
                preset.mosaic = Some(PortableMosaic(Arc::new(read_samples(program)?)));
            }
        }
        preset.load_patch().ok_or(UNSUPPORTED)?;
        Ok(preset)
    }
}

impl Preset {
    /// Kinds that use Nota's file format. Earlier kinds keep their NDMS files.
    pub(super) fn uses_document(&self) -> bool {
        self.effect_state.is_some()
            || self.mosaic.is_some()
            || self.custom.is_some()
            || (self.family == Family::Instrument && matches!(self.kind, 12 | 17))
    }

    pub(super) fn document(&self, samples: &Path) -> io::Result<Document> {
        let invalid = || io::Error::other("The saved preset is damaged.");
        let kind = self.family.kind();
        let builtin = i32::try_from(self.kind).map_err(|_| invalid())?;
        let mut document = Document {
            format_version: 1,
            display_name: self.name.clone(),
            device_type: match kind {
                DeviceKind::Audio => "builtin-effect",
                DeviceKind::Midi => "builtin-midi-effect",
                DeviceKind::Instrument => "builtin-instrument",
            }
            .into(),
            device_name: device_name(kind, builtin).into(),
            builtin_kind: builtin,
            params: Vec::new(),
            named_params: None,
            mosaic_program: None,
            band_text: None,
            custom_scripts: None,
            custom_samples: None,
            plugin_id: String::new(),
            state_base64: String::new(),
            extra: BTreeMap::new(),
        };
        if let Some(PortableCustom(custom)) = &self.custom {
            let values = custom.named_values(kind).map_err(io::Error::other)?;
            document.named_params = Some(values.into_iter().collect());
            document.state_base64 = STANDARD.encode(&custom.state);
            document.custom_scripts = Some(custom.scripts.clone());
            if kind == DeviceKind::Instrument {
                let samples = custom.samples.iter();
                let samples = samples.map(|(name, wav)| (name.clone(), STANDARD.encode(wav)));
                document.custom_samples = Some(samples.collect());
            }
            return Ok(document);
        }
        let patch = self.load_patch().ok_or_else(invalid)?;
        document.named_params = Some(patch.named_values().ok_or_else(invalid)?);
        let state = patch.effect_state();
        if builtin == 29 {
            document.state_base64 = STANDARD.encode(state);
        } else if !state.is_empty() {
            let text = EqAnnotations::parse(Some(state)).map_err(|_| invalid())?;
            let rows = text
                .iter()
                .zip(1..)
                .filter(|((label, note), _)| !label.is_empty() || !note.is_empty())
                .map(|((label, note), band)| BandText {
                    band,
                    label: label.into(),
                    note: note.into(),
                });
            document.band_text = Some(rows.collect());
        }
        if let Some(mosaic) = patch.mosaic() {
            let program = map_files(&mosaic.program, |reference, _| {
                reference
                    .strip_prefix(BUNDLED)
                    .and_then(|slot| mosaic.samples.get(slot.parse::<usize>().ok()?))
                    .and_then(|wav| Some(mosaic_escape(samples.join(sample_name(wav)).to_str()?)))
                    .ok_or_else(invalid)
            })?;
            document.mosaic_program = Some(program);
        }
        Ok(document)
    }

    /// Write each Mosaic sample once. The file name is its digest.
    pub(super) fn store_samples(&self, folder: &Path) -> io::Result<()> {
        let Some(PortableMosaic(mosaic)) = &self.mosaic else {
            return Ok(());
        };
        let directory = LibraryDirectory::open(folder, true)?;
        for wav in &mosaic.samples {
            let name = sample_name(wav);
            if directory.exists(&name)? {
                let (file, _) = directory.open_file_with_identity(OsStr::new(&name))?;
                let mut stored = Vec::new();
                io::Read::read_to_end(
                    &mut io::Read::take(file, wav.len() as u64 + 1),
                    &mut stored,
                )?;
                if stored != *wav {
                    return Err(io::Error::other(format!(
                        "{} changed on disk.",
                        folder.join(name).display()
                    )));
                }
                continue;
            }
            directory
                .stage_with(|file| io::Write::write_all(file, wav))?
                .publish_new(&name)?;
        }
        Ok(())
    }

    /// Read a Nota or NDMS `.notapreset` file. Custom scripts stay unapproved.
    pub(in crate::browser) fn import(path: &Path) -> Result<Self, String> {
        let unreadable = |error: &dyn fmt::Display| format!("Could not read the preset: {error}");
        let path = path.canonicalize().map_err(|error| unreadable(&error))?;
        let file = open_regular(&path).map_err(|error| unreadable(&error))?;
        let bytes = read_bounded(file, "Preset", FILE_LIMIT)?;
        // Some editors add a byte order mark.
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let document: Document =
            serde_json::from_slice(text).map_err(|error| unreadable(&error))?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        document.preset(&stem)
    }
}
