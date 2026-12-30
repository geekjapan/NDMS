// SPDX-License-Identifier: AGPL-3.0-only
// The members of each kind follow Nota PresetService.cs:26-134 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Writes built-in devices as preset files that Nota opens.

use std::{ffi::OsStr, io, path::PathBuf};

use ndms_instruments::aurora_authoring::PresetTable;
use ndms_mcp::mosaic_escape;
use ndms_media::Audio;
use ndms_scripts::LibraryDirectory;

use super::*;

fn invalid() -> io::Error {
    io::Error::other("The saved preset is damaged.")
}

/// The device names of Nota's `displayName()` methods.
fn device_name(kind: DeviceKind, builtin: i32) -> Option<String> {
    let name = match (kind, builtin) {
        (DeviceKind::Audio, 0) => "EQ-8",
        (DeviceKind::Audio, 5) => "Audio Effect Rack",
        (DeviceKind::Audio, 6) => "Valve",
        (DeviceKind::Audio, 9) => "Orbit",
        (DeviceKind::Audio, 13) => "Dynamic EQ-8",
        (DeviceKind::Audio, 16) => "EQ-3",
        (DeviceKind::Audio, 18) => "Level",
        (DeviceKind::Instrument, 3) => "Instrument Rack",
        (DeviceKind::Instrument, 4) => "Drum Rack",
        (DeviceKind::Instrument, preset::EXTERNAL_MIDI) => return Some("External MIDI".into()),
        (DeviceKind::Midi, 0) => "Arp",
        (DeviceKind::Midi, 3) => "Length",
        (DeviceKind::Midi, 6) => "MIDI Effect Rack",
        _ if preset::is_custom(kind, builtin) => return Some("Custom".into()),
        _ => {
            let slug = crate::devices_editor::registered_slug(kind, builtin)?;
            return Some(format!("Nota {}", crate::devices_editor::device_name(slug)));
        }
    };
    Some(format!("Nota {name}"))
}

fn sample_path(folder: &Path, wav: &[u8]) -> io::Result<String> {
    let path = folder.join(sample_name(wav));
    Ok(path.to_str().ok_or_else(invalid)?.to_owned())
}

/// Name each embedded sample by its file. The references of missing samples stay.
fn program(text: &str, samples: &[Vec<u8>], folder: &Path) -> io::Result<String> {
    let mapped = map_mosaic_files(text, |file| {
        let Some(slot) = file.slot else {
            return Ok(None);
        };
        let path = samples.get(slot).map(|wav| sample_path(folder, wav));
        match path {
            Some(Ok(path)) => Ok(Some(mosaic_escape(&path))),
            _ => Err(ndms_instruments::InstrumentError::Invalid(
                "Mosaic preset sample",
            )),
        }
    });
    mapped.map_err(io::Error::other)
}

fn grain_id(source: GrainSource) -> Option<String> {
    let id = serde_json::to_value(source).ok()?;
    Some(id.as_str()?.to_owned())
}

fn sampler_pcm(source: &preset::SamplerSource) -> io::Result<SamplerPcm> {
    let limit = ndms_project::MAX_STATE_BYTES as u64;
    let (audio, channels) =
        Audio::read_wav_bytes_with_decoded_limit(&source.wav, limit).map_err(io::Error::other)?;
    let channels = usize::from(channels.clamp(1, 2));
    let mut pcm = Vec::with_capacity(audio.frames.len() * 4 * channels);
    for frame in &audio.frames {
        for sample in &frame[..channels] {
            pcm.extend(sample.to_le_bytes());
        }
    }
    Ok(SamplerPcm {
        name: source.name.clone(),
        root_note: i32::from(source.root_note),
        sample_rate: i32::try_from(audio.sample_rate).map_err(io::Error::other)?,
        channels: channels as i32,
        pcm_base64: STANDARD.encode(pcm),
    })
}

fn aurora_tables(tables: &PresetTables) -> Option<Vec<AuroraTable>> {
    let rows: Vec<_> = tables
        .tables()
        .into_iter()
        .zip(tables.unreadable())
        .zip(0..)
        .filter_map(|((table, unreadable), osc)| {
            // An entry without data stays unreadable, here and in Nota.
            if let Some(name) = unreadable {
                return Some(AuroraTable {
                    osc,
                    name: name.clone(),
                    origin: 0,
                    frames: 0,
                    use_custom: true,
                    data: String::new(),
                });
            }
            let table = table?;
            Some(AuroraTable {
                osc,
                name: table.name,
                origin: i32::from(table.origin),
                frames: (table.bytes.len() / PresetTable::FRAME_BYTES) as i32,
                use_custom: table.active,
                data: STANDARD.encode(table.bytes),
            })
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}

fn band_text(state: &[u8]) -> io::Result<Vec<BandText>> {
    let text = EqAnnotations::parse(Some(state)).map_err(|_| invalid())?;
    Ok(text
        .iter()
        .zip(1..)
        .filter(|((label, note), _)| !label.is_empty() || !note.is_empty())
        .map(|((label, note), band)| BandText {
            band,
            label: label.into(),
            note: note.into(),
        })
        .collect())
}

impl Preset {
    /// This preset as a file for Nota. Records that a Nota file cannot repeat exactly keep the
    /// NDMS format, and so do plug-ins without a name or with a state that Nota cannot read.
    pub(in crate::browser::presets) fn document(
        &self,
        samples: &Path,
    ) -> io::Result<Option<Document>> {
        let kind = self.family.kind();
        let Ok(builtin) = i32::try_from(self.kind) else {
            return Ok(None);
        };
        if let Some(plugin) = &self.plugin {
            return Ok(self.plugin_document(plugin));
        }
        let Some(device_name) = device_name(kind, builtin) else {
            return Ok(None);
        };
        let mut document = Document {
            display_name: self.name.clone(),
            device_type: match kind {
                DeviceKind::Audio => "builtin-effect",
                DeviceKind::Midi => "builtin-midi-effect",
                DeviceKind::Instrument => "builtin-instrument",
            }
            .into(),
            device_name,
            builtin_kind: builtin,
            ..Document::default()
        };
        if let Some(PortableCustom(custom)) = &self.custom {
            custom.check(kind).map_err(io::Error::other)?;
            let values = custom.named_values(kind).map_err(io::Error::other)?;
            document.named_params = Some(values.into_iter().collect());
            document.state_base64 = STANDARD.encode(&custom.state);
            let scripts = custom.scripts.iter();
            document.custom_scripts = Some(
                scripts
                    .map(|(name, source)| (name.clone(), Some(source.clone())))
                    .collect(),
            );
            if kind == DeviceKind::Instrument {
                let samples = custom.samples.iter();
                let samples = samples.map(|(name, wav)| (name.clone(), Some(STANDARD.encode(wav))));
                document.custom_samples = Some(samples.collect());
            }
            return Ok(Some(document));
        }
        if let Some(PortableRack(rack)) = &self.rack {
            return self.rack_document(document, rack, samples).map(Some);
        }
        let Some(patch) = self.load_patch() else {
            return Ok(None);
        };
        document.named_params = Some(patch.named_values().ok_or_else(invalid)?);
        if kind == DeviceKind::Audio && !self.kept.is_empty() {
            // Only positional values can leave the last controls of a device alone.
            let count = self.kept[0].min(self.params.len());
            document.params = self.params[..count].iter().map(|v| *v as f32).collect();
            document.named_params = None;
        }
        let named = document.named_params.clone().unwrap_or_default();
        let read = PresetPatch::from_file(kind, builtin, &named, &document.params);
        if read.is_none_or(|read| read.values != patch.values) {
            return Ok(None);
        }

        let state = patch.effect_state();
        match (kind, builtin) {
            (DeviceKind::Audio, 29) => document.state_base64 = STANDARD.encode(state),
            (DeviceKind::Audio, _) if !state.is_empty() => {
                document.band_text = Some(band_text(state)?);
            }
            _ => {}
        }
        if let Some(mosaic) = patch.mosaic() {
            document.mosaic_program = Some(program(&mosaic.program, &mosaic.samples, samples)?);
        }
        if let Some(PortableAuroraTables(tables)) = &self.aurora {
            document.aurora_tables = aurora_tables(tables);
        }
        if let Some(PortableTwinPatterns(patterns)) = &self.twin {
            document.state_base64 = STANDARD.encode(patterns.bytes());
        }
        match &self.grain {
            Some(PortableGrain::Factory(source)) => document.grain_source = grain_id(*source),
            Some(PortableGrain::Embedded { sample, source }) => {
                document.grain_source = source.and_then(grain_id);
                document.grain_sample = Some(sample_path(samples, &sample.wav)?);
                document.grain_root_note = Some(i32::from(sample.root_note));
            }
            None => {}
        }
        if let Some(sampler) = &self.sampler {
            document.state_base64 = STANDARD.encode(&sampler.state);
            let source = sampler.source.as_ref();
            document.sampler_source = source
                .map(|PortableSource(source)| sampler_pcm(source))
                .transpose()?;
        }
        Ok(Some(document))
    }

    /// PresetService.cs:33-39 and 106-109.
    fn plugin_document(&self, plugin: &PortablePlugin) -> Option<Document> {
        let device_type = match self.family.kind() {
            DeviceKind::Audio => "plugin-effect",
            DeviceKind::Instrument => "plugin-instrument",
            DeviceKind::Midi => return None,
        };
        let (plugin_id, state, own) = plugin.for_nota(self.nota_plugins.get(&0))?;
        Some(Document {
            display_name: self.name.clone(),
            device_type: device_type.into(),
            device_name: plugin.name.clone(),
            plugin_id,
            state_base64: STANDARD.encode(state),
            own_plugins: if own.id.is_empty() { vec![] } else { vec![own] },
            ..Document::default()
        })
    }

    /// Name the plug-ins of a rack as Nota does (RackState.cpp:84 and 110).
    fn rack_plugins(
        &self,
        kind: DeviceKind,
        builtin: i32,
        state: &[u8],
    ) -> io::Result<(Vec<u8>, Vec<OwnPlugin>)> {
        let mut index = 0;
        let mut copies = Vec::new();
        let state = RackPreset::map_plugins(kind, builtin, state, &mut |id, state, _| {
            let place = index;
            index += 1;
            let Some(name) = self.nota_plugins.get(&place) else {
                return;
            };
            if let Ok(own) = id.parse()
                && let Some((nota, own)) = OwnPlugin::export(own, state)
            {
                (*id, *state) = (name.clone(), nota);
                copies.push(OwnPlugin {
                    index: place,
                    ..own
                });
            }
        });
        Ok((state.map_err(io::Error::other)?, copies))
    }

    fn rack_document(
        &self,
        mut document: Document,
        rack: &RackPreset,
        folder: &Path,
    ) -> io::Result<Document> {
        let (kind, builtin) = (self.family.kind(), document.builtin_kind);
        document.named_params = Some(rack.named_macros(kind, builtin).map_err(io::Error::other)?);
        document.bypassed = rack.bypassed;
        if rack.macro_values().is_some() {
            return Ok(document);
        }
        rack.check(kind, builtin).map_err(io::Error::other)?;
        let mut failure = None;
        let state = RackPreset::map_mosaic(kind, builtin, &rack.state, &mut |text| {
            program(text, &rack.samples, folder).map_err(|error| {
                failure = Some(error);
                ndms_session::SessionError::InvalidEdit("Mosaic preset sample")
            })
        });
        if let Some(failure) = failure {
            return Err(failure);
        }
        let state = state.map_err(io::Error::other)?;
        let (state, copies) = self.rack_plugins(kind, builtin, &state)?;
        document.state_base64 = STANDARD.encode(state);
        document.own_plugins = copies;
        if !rack.grain_samples.is_empty() {
            let rows = rack.grain_samples.iter().map(|row| {
                let wav = rack.samples.get(row.sample).ok_or_else(invalid)?;
                Ok(RackGrain {
                    device_index: row.device_index,
                    chain: i32::try_from(row.chain).map_err(io::Error::other)?,
                    sample: sample_path(folder, wav)?,
                    root_note: i32::from(row.root_note),
                    source: row.source.and_then(grain_id),
                })
            });
            document.rack_grain_samples = Some(rows.collect::<io::Result<_>>()?);
        }
        let scripts = rack.custom_sources.iter();
        let scripts: BTreeMap<_, _> = scripts
            .filter(|(_, source)| !source.is_empty())
            .map(|(name, source)| (name.clone(), Some(source.clone())))
            .collect();
        if !scripts.is_empty() {
            document.custom_scripts = Some(scripts);
        }
        Ok(document)
    }

    /// The audio that a Nota file names by path.
    fn sample_files(&self) -> Vec<&[u8]> {
        let mut files: Vec<&[u8]> = Vec::new();
        if let Some(PortableMosaic(mosaic)) = &self.mosaic {
            files.extend(mosaic.samples.iter().map(Vec::as_slice));
        }
        if let Some(PortableRack(rack)) = &self.rack {
            files.extend(rack.samples.iter().map(Vec::as_slice));
        }
        if let Some(PortableGrain::Embedded { sample, .. }) = &self.grain {
            files.push(&sample.wav);
        }
        files
    }

    /// Write each sample once. The file name is its digest.
    pub(in crate::browser::presets) fn store_samples(&self, folder: &Path) -> io::Result<()> {
        let samples = self.sample_files();
        if samples.is_empty() {
            return Ok(());
        }
        let directory = LibraryDirectory::open(folder, true)?;
        for wav in samples {
            let name = sample_name(wav);
            if directory.exists(&name)? {
                let (file, _) = directory.open_file_with_identity(OsStr::new(&name))?;
                let mut stored = Vec::new();
                io::Read::read_to_end(
                    &mut io::Read::take(file, wav.len() as u64 + 1),
                    &mut stored,
                )?;
                if stored != *wav {
                    let path: PathBuf = folder.join(name);
                    return Err(io::Error::other(format!(
                        "{} changed on disk.",
                        path.display()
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
}
