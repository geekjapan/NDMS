// SPDX-License-Identifier: AGPL-3.0-only
// Every rule here has a line in Nota PresetModel.cs or PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Reads the preset files that Nota accepts. What Nota skips with a warning is skipped here too.

use base64::{
    alphabet,
    engine::{GeneralPurpose, GeneralPurposeConfig},
};
use ndms_instruments::{
    aurora_authoring::{ImportedTable, PresetTable},
    factory_mosaic::factory_mosaic_source,
};
use ndms_media::Audio;
use ndms_session::preset::{RackGrainSample, SamplerPreset, SamplerSource};

use super::{samples::Samples, *};
use crate::custom_devices::{open_regular, read_bounded};

const FILE_LIMIT: usize = 2 * ndms_project::MAX_STATE_BYTES;
const NAME_LIMIT: usize = 200;
const UNAVAILABLE: &str = "NDMS does not have the device of this preset.";
const TOO_LARGE: &str = super::samples::TOO_LARGE;

/// A preset from a file, with what the file named but NDMS could not load.
pub(in crate::browser) struct Imported {
    pub(in crate::browser) preset: Preset,
    warnings: Vec<String>,
    missing: BTreeSet<String>,
}

impl Imported {
    pub(in crate::browser) fn notice(&self) -> String {
        const SHOWN: usize = 3;
        let mut notice = format!("Imported preset “{}”.", self.preset.name);
        for warning in &self.warnings {
            notice.push(' ');
            notice.push_str(warning);
        }
        if !self.missing.is_empty() {
            let names: Vec<_> = self
                .missing
                .iter()
                .take(SHOWN)
                .map(String::as_str)
                .collect();
            notice.push_str(" Could not load ");
            notice.push_str(&names.join(", "));
            if self.missing.len() > SHOWN {
                notice.push_str(&format!(" and {} more", self.missing.len() - SHOWN));
            }
            notice.push('.');
        }
        notice
    }
}

/// `Convert.FromBase64String` skips spaces and line breaks, and ignores unused final bits.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    let space = |ch: char| matches!(ch, ' ' | '\t' | '\r' | '\n');
    if text.contains(space) {
        LENIENT.decode(text.replace(space, "")).ok()
    } else {
        LENIENT.decode(text).ok()
    }
}

/// `File.ReadAllText` reads UTF-8 unless a byte order mark says otherwise.
fn decode_text(bytes: &[u8]) -> String {
    let wide = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, _) = bytes.as_chunks::<2>();
        let units: Vec<_> = pairs.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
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
        let Some(row) = rows.iter().find(|row| row.band == band as i32 + 1) else {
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

/// SamplerPresetSource.cs:96-119. The WAV keeps the channels of the source.
fn sampler_source(source: &SamplerPcm) -> Option<SamplerSource> {
    let channels = usize::try_from(source.channels)
        .ok()
        .filter(|count| (1..=64).contains(count))?;
    let rate = u32::try_from(source.sample_rate)
        .ok()
        .filter(|rate| (1..=768_000).contains(rate))?;
    let pcm = decode_base64(&source.pcm_base64)?;
    if pcm.is_empty() || !pcm.len().is_multiple_of(4 * channels) {
        return None;
    }
    let size = u32::try_from(pcm.len()).ok()?;
    let mut wav = b"RIFF".to_vec();
    wav.extend(size.checked_add(36)?.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(3_u16.to_le_bytes());
    wav.extend((channels as u16).to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend(rate.checked_mul(4 * channels as u32)?.to_le_bytes());
    wav.extend((4 * channels as u16).to_le_bytes());
    wav.extend(32_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(pcm);
    if channels > 2 {
        // NDMS stores mono or stereo. Decode it as any other file with more channels.
        let limit = ndms_project::MAX_STATE_BYTES as u64;
        let (audio, channels) = Audio::read_wav_bytes_with_decoded_limit(&wav, limit).ok()?;
        wav.clear();
        audio.write_wav_to(&mut wav, channels.min(2)).ok()?;
    }
    Some(SamplerSource {
        name: SamplerSource::display_label(&source.name),
        root_note: source.root_note.clamp(0, 127) as u8,
        wav: wav.into(),
    })
}

fn factory_grain(id: &str) -> Option<GrainSource> {
    serde_json::from_value(Value::String(id.to_owned())).ok()
}

struct Reader<'a> {
    document: Document,
    samples: Samples<'a>,
    warnings: Vec<String>,
}

impl Reader<'_> {
    fn warn(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }

    fn state(&self) -> Option<Vec<u8>> {
        decode_base64(&self.document.state_base64)
    }

    /// The state of a device that Nota leaves at its defaults if the state is damaged.
    fn state_or_empty(&mut self) -> Vec<u8> {
        self.state().unwrap_or_else(|| {
            self.warn("The device state is damaged, so it was left out.");
            Vec::new()
        })
    }

    fn named(&self) -> BTreeMap<String, f32> {
        self.document.named_params.clone().unwrap_or_default()
    }

    fn preset(&mut self, name: String) -> Result<Preset, String> {
        let kind = self.document.builtin_kind;
        match self.document.device_type.as_str() {
            "builtin-effect" => self.effect(name, kind),
            "builtin-midi-effect" => self.midi(name, kind),
            // PresetService.cs:479-480: an unknown number is a Synth.
            "builtin-instrument" => {
                self.instrument(name, if (1..=20).contains(&kind) { kind } else { 0 })
            }
            "plugin-effect" => self.plugin(name, DeviceKind::Audio),
            "plugin-instrument" => self.plugin(name, DeviceKind::Instrument),
            _ => Err("This file has no preset type that NDMS knows.".into()),
        }
    }

    fn patch(&self, kind: DeviceKind, builtin: i32) -> Result<PresetPatch, String> {
        PresetPatch::from_file(kind, builtin, &self.named(), &self.document.params)
            .ok_or_else(|| UNAVAILABLE.into())
    }

    fn effect(&mut self, name: String, builtin: i32) -> Result<Preset, String> {
        match builtin {
            5 => return self.rack(name, Family::Audio, builtin),
            28 => return self.custom(name, Family::Audio, builtin),
            _ => {}
        }
        let mut preset = Preset::new(name, Family::Audio, builtin);
        preset.set_controls(&self.patch(DeviceKind::Audio, builtin)?)?;
        let state = match builtin {
            0 | 13 => band_state(self.document.band_text.as_deref().unwrap_or_default())?,
            // A Fusion ignores its state (Device.h:92-93), so damage does not matter.
            29 => self
                .state()
                .filter(|state| state.len() <= preset::MAX_EFFECT_STATE_BYTES)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        preset.effect_state = PortableState::new(state.into());
        Ok(preset)
    }

    fn midi(&mut self, name: String, builtin: i32) -> Result<Preset, String> {
        match builtin {
            6 => return self.rack(name, Family::Midi, builtin),
            7 => return self.custom(name, Family::Midi, builtin),
            _ => {}
        }
        let mut preset = Preset::new(name, Family::Midi, builtin);
        preset.set_controls(&self.patch(DeviceKind::Midi, builtin)?)?;
        Ok(preset)
    }

    fn instrument(&mut self, name: String, builtin: i32) -> Result<Preset, String> {
        match builtin {
            3 | 4 => return self.rack(name, Family::Instrument, builtin),
            20 => return self.custom(name, Family::Instrument, builtin),
            _ => {}
        }
        let family = if builtin == 1 {
            Family::Sampler
        } else {
            Family::Instrument
        };
        let mut patch = self.patch(DeviceKind::Instrument, builtin)?;
        let mut preset = Preset::new(name, family, builtin);
        match builtin {
            1 => {
                if let Some(sampler) = self.sampler(&patch) {
                    preset.sampler = Some(PortableSampler {
                        state: sampler.state,
                        source: sampler.source.map(PortableSource),
                    });
                    return Ok(preset);
                }
            }
            5 => preset.aurora = Some(PortableAuroraTables(self.aurora()?)),
            10 => preset.grain = self.grain()?,
            17 => {
                let mosaic = self.mosaic()?;
                preset.mosaic = mosaic.map(|mosaic| PortableMosaic(Arc::new(mosaic)));
            }
            18 => preset.twin = self.twin(&mut patch),
            _ => {}
        }
        preset.set_controls(&patch)?;
        Ok(preset)
    }

    /// SamplerPresetSource.cs:25-65.
    fn sampler(&mut self, named: &PresetPatch) -> Option<SamplerPreset> {
        if self.document.state_base64.is_empty() {
            return None;
        }
        let state = self.state().filter(|state| state.len() >= 24);
        let Some(state) = state else {
            self.warn("The Sampler state is damaged, so only the controls were loaded.");
            return None;
        };
        let source = match &self.document.sampler_source {
            None => None,
            Some(source) => match sampler_source(source) {
                Some(source) => Some(source),
                None => {
                    let name = source.name.clone();
                    self.samples.missing.insert(name);
                    return None;
                }
            },
        };
        let sampler = SamplerPreset::read(named, &state, source);
        if sampler.is_err() {
            self.warn("The Sampler program could not be read, so only the controls were loaded.");
        }
        sampler.ok()
    }

    /// PresetService.cs:628-667. Every table that the file does not hold is cleared. One that
    /// cannot be read leaves the oscillator as it is (656-661).
    fn aurora(&mut self) -> Result<PresetTables, String> {
        let rows = self.document.aurora_tables.take().unwrap_or_default();
        let mut tables = [None, None];
        let mut unreadable = [None, None];
        for (index, table) in tables.iter_mut().enumerate() {
            let Some(row) = rows.iter().find(|row| row.osc == index as i32) else {
                continue;
            };
            let frames = usize::try_from(row.frames)
                .ok()
                .filter(|count| (1..=PresetTable::MAX_FRAMES).contains(count));
            let imported = frames.and_then(|frames| {
                let bytes = decode_base64(&row.data)?;
                let (samples, rest) = bytes.as_chunks::<4>();
                (rest.is_empty() && bytes.len() == frames * PresetTable::FRAME_BYTES)
                    .then_some(())?;
                let samples = samples.iter().map(|sample| f32::from_le_bytes(*sample));
                let origin = row.origin.clamp(0, 2) as u8;
                let name = row.name.clone();
                ImportedTable::new(name, samples.collect(), origin, false, false).ok()
            });
            match imported {
                Some(imported) => *table = Some((imported, row.use_custom)),
                None => {
                    unreadable[index] = Some(row.name.clone());
                    self.warnings.push(format!(
                        "The table “{}” of oscillator {} could not be read.",
                        row.name,
                        index + 1
                    ));
                }
            }
        }
        PresetTables::from_tables(tables)
            .map(|tables| tables.with_unreadable(unreadable))
            .map_err(|error| error.to_string())
    }

    /// PresetService.cs:538-551. A file path wins over a factory sample.
    fn grain(&mut self) -> Result<Option<PortableGrain>, String> {
        let source = self.document.grain_source.clone().unwrap_or_default();
        if let Some(path) = self
            .document
            .grain_sample
            .take()
            .filter(|path| !path.is_empty())
        {
            let root = self.document.grain_root_note.unwrap_or(60);
            return Ok(self.samples.wav(&path)?.map(|wav| PortableGrain::Embedded {
                source: factory_grain(&source),
                sample: GrainSample {
                    root_note: root.clamp(0, 127) as u8,
                    wav: wav.into(),
                },
            }));
        }
        if source.is_empty() {
            return Ok(None);
        }
        let factory = factory_grain(&source);
        if factory.is_none() {
            self.samples.missing.insert(source);
        }
        Ok(factory.map(PortableGrain::Factory))
    }

    /// PresetService.cs:678-692. A factory multisample wins over a program.
    fn mosaic(&mut self) -> Result<Option<MosaicPreset>, String> {
        let id = self.document.mosaic_source.take().unwrap_or_default();
        let program = if !id.is_empty() {
            let name = Some(self.document.display_name.as_str()).filter(|name| !name.is_empty());
            let name = name
                .or_else(|| factory_mosaic_name(&id))
                .unwrap_or_default();
            let Some(factory) = factory_mosaic_source(&id, name) else {
                self.samples.missing.insert(id);
                return Ok(None);
            };
            let mut samples = Vec::with_capacity(factory.samples.len());
            for sample in factory.samples {
                let mut wav = Vec::new();
                sample
                    .render()
                    .write_wav_to(&mut wav, 1)
                    .map_err(|error| error.to_string())?;
                samples.push(wav);
            }
            return Ok(Some(MosaicPreset {
                program: factory.text,
                samples,
            }));
        } else {
            self.document.mosaic_program.take().unwrap_or_default()
        };
        if program.is_empty() {
            return Ok(None);
        }
        let Some(program) = self.samples.mosaic(&program)? else {
            self.warn("The Mosaic program could not be read.");
            return Ok(None);
        };
        Ok(Some(MosaicPreset {
            program,
            samples: std::mem::take(&mut self.samples.files),
        }))
    }

    /// PresetService.cs:761-769 (TwinInstrument::setState). A state without patterns keeps them.
    fn twin(&mut self, patch: &mut PresetPatch) -> Option<PortableTwinPatterns> {
        let state = self.state().filter(|state| !state.is_empty())?;
        let mut values: Vec<_> = patch
            .values
            .iter()
            .map(|value| value.unwrap_or_default())
            .collect();
        let patterns = PresetPatterns::read(&state, &mut values).ok()?;
        for (slot, value) in patch.values.iter_mut().zip(values) {
            if let Some(slot) = slot {
                *slot = value;
            }
        }
        patterns.map(PortableTwinPatterns)
    }

    fn rack(&mut self, name: String, family: Family, builtin: i32) -> Result<Preset, String> {
        let kind = family.kind();
        let mut preset = Preset::new(name, family, builtin);
        let mut state = self.state_or_empty();
        preset.nota_plugins = self.rack_plugins(kind, builtin, &mut state);
        let mut rack = None;
        if !state.is_empty() {
            let scripts = self.scripts();
            let mut failure = None;
            let read =
                RackPreset::from_state(kind, builtin, &state, &scripts, &mut |program| match self
                    .samples
                    .mosaic(program)
                {
                    Ok(Some(program)) => Ok(program),
                    Ok(None) => {
                        self.warnings
                            .push("A Mosaic program in the rack could not be read.".into());
                        Ok(String::new())
                    }
                    Err(error) => {
                        failure = Some(error);
                        Err(ndms_session::SessionError::InvalidEdit(TOO_LARGE))
                    }
                });
            if let Some(failure) = failure {
                return Err(failure);
            }
            match read {
                Ok((read, reset)) => {
                    rack = Some(read);
                    if reset > 0 {
                        self.warn(format!(
                            "The settings of {reset} plug-in{} in the rack are too large for NDMS.",
                            if reset == 1 { "" } else { "s" },
                        ));
                    }
                }
                Err(_) => self.warn("The rack's contents could not be read."),
            }
        }
        let mut rack = match rack {
            Some(rack) => rack,
            None => RackPreset::from_macros(kind, builtin, &self.named())
                .map_err(|error| error.to_string())?,
        };
        if rack.macro_values().is_none() {
            self.rack_grains(kind, builtin, &mut rack)?;
            rack.samples = std::mem::take(&mut self.samples.files);
        }
        rack.bypassed = self.document.bypassed;
        rack.check(kind, builtin)
            .map_err(|error| error.to_string())?;
        preset.rack = Some(PortableRack(Arc::new(rack)));
        Ok(preset)
    }

    /// The names that Nota gave the plug-ins of a rack. NDMS puts back what it added for itself.
    fn rack_plugins(
        &self,
        kind: DeviceKind,
        builtin: i32,
        state: &mut Vec<u8>,
    ) -> BTreeMap<usize, String> {
        let mut names = BTreeMap::new();
        let mut index = 0;
        let own = &self.document.own_plugins;
        let read = RackPreset::map_plugins(kind, builtin, state, &mut |id, state, _| {
            if ndms_session::NotaPlugin::parse(id).is_some() {
                names.insert(index, id.clone());
            }
            if let Some(own) = own.iter().find(|own| own.index == index) {
                own.restore(id, state);
            }
            index += 1;
        });
        if let Ok(read) = read
            && !own.is_empty()
        {
            *state = read;
        }
        names
    }

    /// PresetService.cs:574-589. The last sample for a chain wins.
    fn rack_grains(
        &mut self,
        kind: DeviceKind,
        builtin: i32,
        rack: &mut RackPreset,
    ) -> Result<(), String> {
        let rows = self.document.rack_grain_samples.take().unwrap_or_default();
        let first = self.samples.files.len();
        let mut placed = BTreeMap::new();
        for row in rows {
            let Ok(chain) = usize::try_from(row.chain) else {
                self.samples.missing.insert(row.sample);
                continue;
            };
            let mut binding = RackGrainSample {
                device_index: row.device_index,
                chain,
                sample: 0,
                root_note: row.root_note.clamp(0, 127) as u8,
                source: row.source.as_deref().and_then(factory_grain),
            };
            if !rack.accepts_grain(kind, builtin, &binding) {
                let name = super::samples::file_name(&row.sample).to_owned();
                self.samples.missing.insert(name);
                continue;
            }
            if let Some(slot) = self.samples.slot(&row.sample)? {
                binding.sample = slot;
                placed.insert((binding.device_index, binding.chain), binding);
            }
        }
        // Drop the audio of a row that a later one replaced.
        let used: BTreeSet<_> = placed.values().map(|binding| binding.sample).collect();
        let mut moved = BTreeMap::new();
        let files = std::mem::take(&mut self.samples.files);
        for (slot, wav) in files.into_iter().enumerate() {
            if slot < first || used.contains(&slot) {
                moved.insert(slot, self.samples.files.len());
                self.samples.files.push(wav);
            }
        }
        rack.grain_samples = placed
            .into_values()
            .map(|mut binding| {
                binding.sample = moved[&binding.sample];
                binding
            })
            .collect();
        Ok(())
    }

    fn scripts(&self) -> BTreeMap<String, String> {
        let scripts = self.document.custom_scripts.iter().flatten();
        scripts
            .filter_map(|(name, source)| Some((name.clone(), source.clone()?)))
            .filter(|(_, source)| source.len() <= SOURCE_LIMIT && !source.contains('\0'))
            .collect()
    }

    /// PresetService.cs:139-149, 385-407 and 886-905. A device without its script waits for it.
    fn custom(&mut self, name: String, family: Family, builtin: i32) -> Result<Preset, String> {
        let kind = family.kind();
        let mut preset = Preset::new(name, family, builtin);
        let state = self.state_or_empty();
        let samples = self.document.custom_samples.iter().flatten();
        let mut custom = CustomPreset {
            state,
            scripts: self.scripts(),
            samples: samples
                .filter_map(|(name, wav)| Some((name.clone(), decode_base64(wav.as_ref()?)?)))
                .collect(),
            controls: BTreeMap::new(),
        };
        if custom.state.is_empty() {
            custom = CustomPreset::default();
        } else if custom.check(kind).is_err() {
            custom.scripts.clear();
            if custom.check(kind).is_err() {
                self.warn("The device state is damaged, so it was left out.");
                custom = CustomPreset::default();
            }
        }
        if custom.state.is_empty() && kind != DeviceKind::Instrument {
            custom.controls = self
                .named()
                .into_iter()
                .map(|(name, value)| (name, value.clamp(0., 1.)))
                .collect();
        }
        if !custom.is_complete() {
            self.warn("The file has no script for this device, so the device stays off.");
        }
        preset.custom = Some(PortableCustom(Arc::new(custom)));
        Ok(preset)
    }

    /// PresetService.cs:505-525. Placing it needs the plug-in and its usual approval.
    fn plugin(&mut self, name: String, kind: DeviceKind) -> Result<Preset, String> {
        let mut state = self.state_or_empty();
        let mut id = self.document.plugin_id.clone();
        if let Some(own) = self.document.own_plugins.first() {
            own.restore(&mut id, &mut state);
        }
        let title = Some(self.document.device_name.trim()).filter(|name| !name.is_empty());
        let title = title.unwrap_or(plugin::UNNAMED);
        let mut preset = PortablePlugin::imported(title.into(), &id, state)?
            .preset(name, kind)
            .ok_or(UNAVAILABLE)?;
        if ndms_session::NotaPlugin::parse(&self.document.plugin_id).is_some() {
            let name = std::mem::take(&mut self.document.plugin_id);
            preset.nota_plugins.insert(0, name);
        }
        Ok(preset)
    }
}

/// MosaicSources.cs:40-54.
fn factory_mosaic_name(id: &str) -> Option<&'static str> {
    Some(match id {
        "felt-piano" => "Felt Piano",
        "glass-mallets" => "Glass Mallets",
        "nylon" => "Nylon Guitar",
        "brass-pluck" => "Brass Pluck",
        "warm-pad" => "Warm Pad",
        "music-box" => "Music Box",
        _ => return None,
    })
}

impl Preset {
    /// Store the values that a patch sets, and remember those that it leaves to the device.
    fn set_controls(&mut self, patch: &PresetPatch) -> Result<(), String> {
        let (kind, builtin) = (patch.kind, patch.builtin_kind);
        if patch.values.is_empty() {
            return Ok(());
        }
        let defaults = kind
            .builtin_parameter_defaults(builtin)
            .filter(|defaults| defaults.len() == patch.values.len())
            .ok_or(UNAVAILABLE)?;
        let all = PresetPatch::from_values(kind, builtin, &defaults).ok_or(UNAVAILABLE)?;
        self.params = patch
            .values
            .iter()
            .zip(&defaults)
            .map(|(value, default)| value.map_or(*default, f64::from))
            .collect();
        self.kept = patch
            .values
            .iter()
            .zip(&all.values)
            .enumerate()
            .filter(|(_, (value, sound))| value.is_none() && sound.is_some())
            .map(|(index, _)| index)
            .collect();
        Ok(())
    }

    /// Read a Nota or NDMS `.notapreset` file. Custom scripts stay unapproved.
    /// `folders` holds the Samples folder and the browser's other sample folders.
    pub(in crate::browser) fn import(
        path: &Path,
        folders: &[std::path::PathBuf],
    ) -> Result<Imported, String> {
        let unreadable = |error: &dyn fmt::Display| format!("Could not read the preset: {error}");
        let path = path.canonicalize().map_err(|error| unreadable(&error))?;
        let file = open_regular(&path).map_err(|error| unreadable(&error))?;
        let text = decode_text(&read_bounded(file, "Preset", FILE_LIMIT)?);
        // System.Text.Json keeps the last of two members with one name, as a Value does.
        let value: Value = serde_json::from_str(&text).map_err(|error| unreadable(&error))?;
        drop(text);
        if !value.is_object() {
            return Err(unreadable(&"the file is not a preset"));
        }
        let document: Document =
            serde_json::from_value(value).map_err(|error| unreadable(&error))?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let title = Some(document.display_name.trim()).filter(|name| !name.is_empty());
        let name: String = title
            .unwrap_or(&stem)
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .take(NAME_LIMIT)
            .collect();
        let mut reader = Reader {
            document,
            samples: Samples::new(folders),
            warnings: Vec::new(),
        };
        let mut preset = reader.preset(name)?;
        let placeable = preset.plugin.is_some() || preset.rack.is_some() || preset.custom.is_some();
        if !placeable && preset.load_patch().is_none_or(|patch| !patch.is_valid()) {
            return Err(UNAVAILABLE.into());
        }
        preset.identity = Arc::new(());
        preset.find_missing_parts();
        Ok(Imported {
            preset,
            warnings: reader.warnings,
            missing: reader.samples.missing,
        })
    }
}
