// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicTools.cs and PresetService.cs at ea4778c2.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_racks::{Payload, RackKind, RackState};

use super::*;

#[derive(Debug)]
pub struct PreparedMosaicPresetProgram {
    expected: Stamp,
    snapshot: crate::Snapshot,
    track: Option<TrackId>,
    chain: Option<usize>,
    name: String,
}

impl ProjectSession {
    pub fn prepare_mosaic_preset(
        &self,
        expected: Stamp,
        track: Option<TrackId>,
        chain: Option<usize>,
        name: &str,
    ) -> Result<Option<PreparedMosaicPresetProgram>, SessionError> {
        self.check_stamp(expected)?;
        let track = if let Some(chain) = chain {
            if !track.is_some_and(|track| self.has_mosaic_preset_chain(track, chain)) {
                return Ok(None);
            }
            track
        } else {
            track.filter(|&track| {
                self.track_index(track).is_some_and(|index| {
                    let node = &self.document().manifest()["tracks"][index];
                    node["type"].as_u64() == Some(u64::from(TrackKind::Instrument.code()))
                        && node["instrument"]["kind"].as_i64() == Some(i64::from(MOSAIC))
                        && node["instrument"]["pluginId"]
                            .as_str()
                            .is_none_or(str::is_empty)
                })
            })
        };
        Ok(Some(PreparedMosaicPresetProgram {
            expected,
            snapshot: self.current.clone(),
            track,
            chain,
            name: name.into(),
        }))
    }

    fn has_mosaic_preset_chain(&self, track: TrackId, chain: usize) -> bool {
        let Some(index) = self.track_index(track) else {
            return false;
        };
        let instrument = &self.document().manifest()["tracks"][index]["instrument"];
        rack(self.document(), instrument)
            .and_then(|rack| rack.chains.into_iter().nth(chain))
            .is_some_and(|chain| {
                chain.instrument.kind == MOSAIC && chain.instrument.plugin_id.is_empty()
            })
    }
}

impl PreparedMosaicPresetProgram {
    pub fn prepare(
        self,
        program: Option<&str>,
        samples: Vec<impl Into<MosaicSample>>,
        overrides: &[(&str, f32)],
    ) -> Result<(EditPreview, TrackId), SessionError> {
        let samples: Vec<_> = samples.into_iter().map(Into::into).collect();
        if let Some(program) = program {
            validate_install(program, &samples, false)?;
        } else if !samples.is_empty() {
            return Err(SessionError::InvalidEdit("Unexpected Mosaic samples"));
        }
        let mut affected = None;
        let preview = self.snapshot.build_preview(
            self.expected,
            |candidate| {
                let track = if let Some(track) = self.track {
                    track
                } else {
                    candidate.create_track(TrackKind::Instrument, &self.name)?;
                    let track = candidate.ids.0.last().expect("new track identity").id;
                    crate::device::apply(
                        candidate,
                        &Command::InsertDevice {
                            track,
                            kind: DeviceKind::Instrument,
                            builtin_kind: MOSAIC,
                            index: 0,
                        },
                    )?;
                    track
                };
                install_preset(candidate, track, self.chain, program, &samples, overrides)?;
                affected = Some(track);
                Ok(())
            },
            false,
        )?;
        Ok((preview, affected.expect("preset preview selected a track")))
    }
}

#[derive(Clone, Debug)]
pub struct PreparedFactoryMosaicPreset {
    program: PreparedProgram,
    samples: Arc<Vec<MosaicSample>>,
    overrides: Vec<(&'static str, f32)>,
}

#[derive(Clone, Debug)]
enum PreparedProgram {
    Preset(Option<String>),
    Relink {
        layout: Arc<MosaicLayout>,
        path: PathBuf,
    },
    RelinkFolder {
        layout: Arc<MosaicLayout>,
        slots: Vec<Option<usize>>,
    },
}

impl PartialEq for PreparedFactoryMosaicPreset {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.samples, &other.samples)
    }
}

impl PreparedFactoryMosaicPreset {
    pub fn prepare(
        preset: &FactoryMosaicPreset,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, SessionError> {
        let overrides = preset
            .parameters()
            .into_iter()
            .filter(|(id, _)| *id != "view")
            .collect();
        let mut samples = Vec::new();
        let mut program = None;
        if let Some(factory) = preset.program() {
            for sample in factory.samples {
                if cancelled() {
                    return Err(SessionError::InvalidEdit("Mosaic preparation cancelled"));
                }
                samples.push(PreparedAudio::stage(Arc::new(sample.render()), 2)?.into());
            }
            validate_install(&factory.text, &samples, false)?;
            program = Some(factory.text);
        }
        Ok(Self {
            program: PreparedProgram::Preset(program),
            samples: samples.into(),
            overrides,
        })
    }

    /// Prepare a detached import with bundled samples for a later command batch.
    pub fn from_import(
        program: String,
        samples: Vec<impl Into<MosaicSample>>,
        overrides: Vec<(&'static str, f32)>,
    ) -> Result<Self, SessionError> {
        let samples: Vec<_> = samples.into_iter().map(Into::into).collect();
        validate_install(&program, &samples, false)?;
        ndms_instruments::mosaic_program_summary(&program)?;
        program_state(None, "", &overrides)?;
        Ok(Self {
            program: PreparedProgram::Preset(Some(program)),
            samples: samples.into(),
            overrides,
        })
    }

    /// Prepare the program of a user's preset. It may name samples that were not found, as in
    /// PresetService.cs:689-690. Those zones stay silent, and the card lists the missing samples.
    pub(crate) fn from_user_preset(
        program: String,
        samples: Vec<PreparedAudio>,
    ) -> Result<Self, SessionError> {
        let samples: Vec<_> = samples.into_iter().map(Into::into).collect();
        validate_install(&program, &samples, true)?;
        ndms_instruments::mosaic_program_summary(&program)?;
        Ok(Self {
            program: PreparedProgram::Preset(Some(program)),
            samples: samples.into(),
            overrides: Vec::new(),
        })
    }

    /// Copy the selected SoundFont's exact sample extents without reimporting the preset.
    pub fn relink_soundfont(
        layout: Arc<MosaicLayout>,
        path: &Path,
        file: std::fs::File,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, SessionError> {
        let samples: Vec<_> = layout
            .copy_soundfont_samples(path, file, cancelled)?
            .into_iter()
            .map(Into::into)
            .collect();
        Ok(Self {
            program: PreparedProgram::Relink {
                layout,
                path: path.to_owned(),
            },
            samples: samples.into(),
            overrides: Vec::new(),
        })
    }

    /// Replace missing file references with samples located in a user-selected folder, keeping
    /// every zone and group setting intact.
    pub fn relink_folder(
        layout: Arc<MosaicLayout>,
        slots: Vec<Option<usize>>,
        samples: Vec<impl Into<MosaicSample>>,
    ) -> Result<Self, SessionError> {
        let samples: Vec<_> = samples.into_iter().map(Into::into).collect();
        if slots.len() != layout.file_references.len()
            || !slots.iter().any(Option::is_some)
            || slots
                .iter()
                .flatten()
                .any(|&slot| slot >= samples.len())
        {
            return Err(SessionError::InvalidEdit("Invalid Mosaic folder relink"));
        }
        Ok(Self {
            program: PreparedProgram::RelinkFolder { layout, slots },
            samples: samples.into(),
            overrides: Vec::new(),
        })
    }

    /// Return only the ordinals and numeric fields used by script edits.
    pub fn script_snapshot(&self) -> Result<String, SessionError> {
        let PreparedProgram::Preset(program) = &self.program else {
            return Err(SessionError::InvalidEdit(
                "SoundFont relink requires an existing map",
            ));
        };
        script_mosaic_snapshot(program.as_deref().unwrap_or_default())
    }

    pub fn parameter_overrides(&self) -> &[(&'static str, f32)] {
        &self.overrides
    }

    pub(crate) fn install_in_rack(
        &self,
        candidate: &mut Candidate<'_>,
        position: crate::identity::DevicePosition,
        rack: &mut RackState,
        chain: usize,
    ) -> Result<Option<BTreeSet<usize>>, SessionError> {
        let node = crate::device::get(candidate, position);
        if position.kind != DeviceKind::Instrument
            || (!node["pluginId"].is_null() && node["pluginId"] != "")
        {
            return Err(SessionError::InvalidEdit(
                "expected a native instrument rack",
            ));
        }
        let replaced = (!matches!(self.program, PreparedProgram::Preset(None)))
            .then(|| rack_reset_slots(rack, chain))
            .transpose()?;
        match &self.program {
            PreparedProgram::Preset(program) => install_chain(
                candidate,
                position.track,
                rack,
                chain,
                program.as_deref(),
                &self.samples,
                &self.overrides,
            )?,
            PreparedProgram::Relink { layout, path } => {
                let old = rack_mosaic_state(rack, chain)?;
                let state =
                    relink_state(candidate, position.track, old, layout, path, &self.samples)?;
                rack.chains[chain].instrument.payload = Payload::Bytes(state);
            }
            PreparedProgram::RelinkFolder { layout, slots } => {
                let old = rack_mosaic_state(rack, chain)?;
                let state = relink_folder_state(
                    candidate,
                    position.track,
                    old,
                    layout,
                    slots,
                    &self.samples,
                )?;
                rack.chains[chain].instrument.payload = Payload::Bytes(state);
            }
        }
        register_samples(candidate, &self.samples);
        Ok(replaced)
    }

    pub(crate) fn install(
        &self,
        candidate: &mut Candidate<'_>,
        track: TrackId,
        chain: Option<usize>,
    ) -> Result<(), SessionError> {
        if let Some(chain) = chain {
            return crate::rack_edit::apply_track_rack(
                candidate,
                track,
                &crate::RackEdit::LoadMosaicPreset {
                    chain,
                    preset: self.clone(),
                },
            );
        }
        match &self.program {
            PreparedProgram::Preset(program) => install_preset(
                candidate,
                track,
                None,
                program.as_deref(),
                &self.samples,
                &self.overrides,
            ),
            PreparedProgram::Relink { layout, path } => {
                let index = checked_track(candidate, track)?;
                let node = &candidate.manifest["tracks"][index]["instrument"];
                let old = crate::device::read_native_state_from(&candidate.document, node)?
                    .ok_or(SessionError::InvalidEdit("Missing Mosaic program"))?;
                let mut state = relink_state(candidate, index, &old, layout, path, &self.samples)?;
                let position = crate::identity::DevicePosition {
                    track: index,
                    kind: DeviceKind::Instrument,
                    index: 0,
                };
                prune_program_slots(candidate, position, vec![&mut state], program_slots(&old))?;
                register_samples(candidate, &self.samples);
                let reference = candidate.stage_tracked_state(&state)?;
                set_program_reference(candidate, index, reference)
            }
            PreparedProgram::RelinkFolder { layout, slots } => {
                let index = checked_track(candidate, track)?;
                let node = &candidate.manifest["tracks"][index]["instrument"];
                let old = crate::device::read_native_state_from(&candidate.document, node)?
                    .ok_or(SessionError::InvalidEdit("Missing Mosaic program"))?;
                let mut state =
                    relink_folder_state(candidate, index, &old, layout, slots, &self.samples)?;
                let position = crate::identity::DevicePosition {
                    track: index,
                    kind: DeviceKind::Instrument,
                    index: 0,
                };
                prune_program_slots(candidate, position, vec![&mut state], program_slots(&old))?;
                register_samples(candidate, &self.samples);
                let reference = candidate.stage_tracked_state(&state)?;
                set_program_reference(candidate, index, reference)
            }
        }
    }
}

fn relink_state(
    candidate: &mut Candidate<'_>,
    index: usize,
    old: &[u8],
    layout: &MosaicLayout,
    path: &Path,
    samples: &[MosaicSample],
) -> Result<Vec<u8>, SessionError> {
    let instrument = &mut candidate.manifest["tracks"][index]["instrument"];
    let offset = attach(instrument, candidate.document.to_mut(), samples)?;
    let program = layout.relinked_soundfont(authoring_program(Some(old))?, path, offset)?;
    Ok(with_mosaic_program(Some(old), &program)?)
}

fn relink_folder_state(
    candidate: &mut Candidate<'_>,
    index: usize,
    old: &[u8],
    layout: &MosaicLayout,
    slots: &[Option<usize>],
    samples: &[MosaicSample],
) -> Result<Vec<u8>, SessionError> {
    let instrument = &mut candidate.manifest["tracks"][index]["instrument"];
    let offset = attach(instrument, candidate.document.to_mut(), samples)?;
    let program = layout.relinked_files(authoring_program(Some(old))?, slots, offset)?;
    Ok(with_mosaic_program(Some(old), &program)?)
}

fn install_preset(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    chain: Option<usize>,
    program: Option<&str>,
    samples: &[MosaicSample],
    overrides: &[(&str, f32)],
) -> Result<(), SessionError> {
    if let Some(chain) = chain {
        let index = candidate.track_index(track)?;
        let mut rack = rack(
            &candidate.document,
            &candidate.manifest["tracks"][index]["instrument"],
        )
        .ok_or(SessionError::InvalidEdit("Unknown Mosaic rack"))?;
        install_chain(
            candidate, index, &mut rack, chain, program, samples, overrides,
        )?;
        let reference = candidate.stage_tracked_state(&rack.encode()?)?;
        candidate.manifest["tracks"][index]["instrument"]["state"] = json!(reference);
    } else if let Some(program) = program {
        install_program(candidate, track, program, samples, overrides)?;
    } else {
        let index = checked_track(candidate, track)?;
        let document = candidate.document.as_ref().clone();
        let instrument = &candidate.manifest["tracks"][index]["instrument"];
        let old = crate::device::read_native_state_from(&document, instrument)?;
        let state = preset_state(old.as_deref(), None, overrides)?;
        store_program(candidate, index, document, &state)?;
    }
    register_samples(candidate, samples);
    Ok(())
}

fn install_chain(
    candidate: &mut Candidate<'_>,
    index: usize,
    rack: &mut RackState,
    chain: usize,
    program: Option<&str>,
    samples: &[MosaicSample],
    overrides: &[(&str, f32)],
) -> Result<(), SessionError> {
    // All Mosaic children, including nested pads, use the owning track's table.
    let mut document = candidate.document.as_ref().clone();
    let instrument = &mut candidate.manifest["tracks"][index]["instrument"];
    let child = &mut rack
        .chains
        .get_mut(chain)
        .filter(|chain| {
            matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
                && chain.instrument.kind == MOSAIC
                && chain.instrument.plugin_id.is_empty()
        })
        .ok_or(SessionError::InvalidEdit(
            "Chain needs a native Mosaic instrument",
        ))?
        .instrument;
    let shifted = program
        .map(|source| {
            let offset = attach(instrument, &mut document, samples)?;
            shift_slots(source, offset)
        })
        .transpose()?;
    let state = preset_state(child.payload.bytes(), shifted.as_deref(), overrides)?;
    if shifted.is_some() {
        check_playable(
            &document,
            &json!({"kind": MOSAIC, "mosaicSamples": instrument["mosaicSamples"]}),
            &state,
            samples,
        )?;
    }
    child.payload = Payload::Bytes(state);
    candidate.document = Cow::Owned(document);
    Ok(())
}

fn register_samples(candidate: &mut Candidate<'_>, samples: &[MosaicSample]) {
    for asset in samples {
        let path = asset.reference().expect("installed sample path");
        candidate.sample_prune_candidates.insert(path.into());
        candidate.prepared_samples.extend(asset.resident().cloned());
    }
}

fn rack(document: &ndms_project::ProjectDocument, instrument: &Value) -> Option<RackState> {
    if instrument["pluginId"]
        .as_str()
        .is_some_and(|id| !id.is_empty())
    {
        return None;
    }
    let kind = match instrument["kind"].as_i64()? {
        3 => RackKind::Instrument,
        4 => RackKind::Drum,
        _ => return None,
    };
    ndms_racks::read_state(document, kind, instrument["state"].as_str()).ok()
}

fn attach(
    instrument: &mut Value,
    document: &mut ndms_project::ProjectDocument,
    samples: &[MosaicSample],
) -> Result<usize, SessionError> {
    let table = &mut instrument["mosaicSamples"];
    if table.is_null() {
        *table = json!([]);
    }
    let references = table
        .as_array_mut()
        .ok_or(SessionError::MalformedField("mosaicSamples"))?;
    let offset = references.len();
    if offset.saturating_add(samples.len()) > MAX_PROGRAM_FILES {
        return Err(SessionError::InvalidEdit("Mosaic sample table is full"));
    }
    for asset in samples {
        references.push(json!({"sample": asset.reference()?}));
    }
    *document = grant_samples(document, samples)?;
    Ok(offset)
}

fn shift_slots(program: &str, offset: usize) -> Result<String, SessionError> {
    let mut adjusted = String::with_capacity(program.len());
    for line in program.lines() {
        let mut fields = line.split_ascii_whitespace();
        let slot = (fields.next() == Some("file"))
            .then(|| fields.next()?.strip_prefix(MOSAIC_SAMPLE_PREFIX))
            .flatten();
        // A preset keeps the reference of a sample that was not found.
        if let Some(slot) = slot {
            let slot: usize = slot
                .parse()
                .map_err(|_| SessionError::InvalidEdit("Invalid Mosaic sample slot"))?;
            writeln!(adjusted, "file {MOSAIC_SAMPLE_PREFIX}{}", offset + slot).unwrap();
        } else {
            writeln!(adjusted, "{line}").unwrap();
        }
    }
    Ok(adjusted)
}

fn preset_state(
    old: Option<&[u8]>,
    program: Option<&str>,
    overrides: &[(&str, f32)],
) -> Result<Vec<u8>, SessionError> {
    let old = old.filter(|state| !state.is_empty());
    let text = match program {
        Some(text) => text,
        None => authoring_program(old)?,
    };
    program_state(old, text, overrides)
}
