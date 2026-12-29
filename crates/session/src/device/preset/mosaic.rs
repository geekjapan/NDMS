// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic presets carry their program text, as in Nota PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::BTreeMap, fs::File, path::Path, sync::Arc};

use ndms_instruments::{
    MOSAIC_SAMPLE_PREFIX, MosaicSourceKey, map_mosaic_files, mosaic_program_text,
    read_mosaic_program_samples,
};
use ndms_media::Audio;
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, ProjectDocument};
use serde_json::Value;

use super::{PresetPatch, UNSUPPORTED, read_node};
use crate::device::{code, read_native_state_from};
use crate::edit::Candidate;
use crate::mosaic_authoring::{MOSAIC, PreparedFactoryMosaicPreset};
use crate::{DeviceKind, ProjectSession, SessionError, TrackId};

const EXTERNAL: &str = "Mosaic preset needs samples imported into the project";
const LIMIT: &str = "Mosaic preset exceeds its size limit";
const TOO_LARGE: SessionError = SessionError::InvalidEdit(LIMIT);

/// A program with its samples. A `file` record names `bundleSample:N`, where N indexes the WAV
/// files. Another reference is a sample that was not found. It stays, so that the user can
/// still see its name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MosaicPreset {
    pub program: String,
    pub samples: Vec<Vec<u8>>,
}

/// Renumber the bundled samples of a program. References to missing samples stay.
pub(super) fn renumber(
    program: &str,
    slot: &mut impl FnMut(usize) -> Result<usize, SessionError>,
) -> Result<String, SessionError> {
    map_mosaic_files(program, |file| {
        file.slot
            .map(|index| Ok(format!("{MOSAIC_SAMPLE_PREFIX}{}", slot(index)?)))
            .transpose()
    })
}

/// Collects the samples of a device into WAV files, each of them once.
pub(super) struct Samples<'a> {
    document: &'a ProjectDocument,
    limit: &'static str,
    external: &'static str,
    pub remaining: usize,
    pub files: Vec<Vec<u8>>,
    slots: BTreeMap<usize, usize>,
    imported: BTreeMap<MosaicSourceKey, usize>,
}

impl<'a> Samples<'a> {
    pub fn new(
        document: &'a ProjectDocument,
        remaining: usize,
        external: &'static str,
        limit: &'static str,
    ) -> Self {
        Self {
            document,
            limit,
            external,
            remaining,
            files: Vec::new(),
            slots: BTreeMap::new(),
            imported: BTreeMap::new(),
        }
    }

    fn push(&mut self, audio: &Audio, channels: u16) -> Result<usize, SessionError> {
        let left = audio
            .frames
            .len()
            .checked_mul(8)
            .and_then(|bytes| bytes.checked_add(44))
            .and_then(|size| self.remaining.checked_sub(size));
        let Some(left) = left else {
            return Err(SessionError::InvalidEdit(self.limit));
        };
        self.remaining = left;
        let mut wav = Vec::new();
        audio.write_wav_to(&mut wav, channels)?;
        self.files.push(wav);
        Ok(self.files.len() - 1)
    }

    /// Decode one project sample and store it as a self-contained WAV file.
    pub fn embed(&mut self, reference: &str) -> Result<usize, SessionError> {
        if let Some((audio, channels)) = self.document.resident_sample(Path::new(reference)) {
            let audio = Arc::clone(audio);
            return self.push(&audio, channels);
        }
        let file = File::open(self.document.resolve_sample(reference)?)?;
        let (audio, channels) =
            Audio::read_wav_file_with_decoded_limit(&file, Some(self.remaining as u64))?;
        self.push(&audio, channels)
    }

    /// Point a program at the collected files. `rows` is the sample table of its device.
    pub fn program(&mut self, program: &str, rows: &Value) -> Result<String, SessionError> {
        let mut loaded = None;
        let mut index = 0;
        map_mosaic_files(program, |file| {
            let position = index;
            index += 1;
            let slot = if let Some(slot) = file.slot {
                if let Some(&slot) = self.slots.get(&slot) {
                    slot
                } else {
                    let reference = rows[slot]["sample"]
                        .as_str()
                        .ok_or(SessionError::InvalidEdit(self.external))?;
                    let stored = self.embed(reference)?;
                    self.slots.insert(slot, stored);
                    stored
                }
            } else {
                if loaded.is_none() {
                    loaded = Some(read_mosaic_program_samples(self.document, program, rows)?);
                }
                let asset = loaded.as_ref().and_then(|loaded| loaded.file(position));
                let Some(asset) = asset else {
                    return Ok(None);
                };
                if let Some(&slot) = self.imported.get(&asset.key) {
                    slot
                } else {
                    let slot = self.push(&asset.audio, asset.channels)?;
                    self.imported.insert(asset.key.clone(), slot);
                    slot
                }
            };
            Ok(Some(format!("{MOSAIC_SAMPLE_PREFIX}{slot}")))
        })
    }
}

impl MosaicPreset {
    /// Return the loaded program with its samples, or nothing for an empty Mosaic.
    pub fn capture(session: &ProjectSession, track: TrackId) -> Result<Option<Self>, SessionError> {
        let node = read_node(session, track, DeviceKind::Instrument, 0).ok_or(UNSUPPORTED)?;
        if code(node, DeviceKind::Instrument)? != MOSAIC {
            return Err(UNSUPPORTED);
        }
        let document = session.document();
        let state = read_native_state_from(document, node)?;
        let program = mosaic_program_text(state.as_deref())?;
        if program.is_empty() {
            return Ok(None);
        }
        let remaining = MAX_STATE_BYTES
            .checked_sub(program.len())
            .ok_or(TOO_LARGE)?;
        let mut samples = Samples::new(document, remaining, EXTERNAL, LIMIT);
        let program = samples.program(program, &node["mosaicSamples"])?;
        Ok(Some(Self {
            program,
            samples: samples.files,
        }))
    }

    /// Every `file` record has its sample.
    pub fn is_complete(&self) -> bool {
        is_complete(&self.program)
    }

    pub(super) fn apply(
        &self,
        edit: &mut Candidate<'_>,
        track: TrackId,
    ) -> Result<(), SessionError> {
        let mut remaining = MAX_STATE_BYTES
            .checked_sub(self.program.len())
            .ok_or(TOO_LARGE)?;
        let mut samples = Vec::with_capacity(self.samples.len());
        for wav in &self.samples {
            if wav.len() > remaining {
                return Err(TOO_LARGE);
            }
            let (audio, channels) =
                Audio::read_wav_bytes_with_decoded_limit(wav, remaining as u64)?;
            remaining = audio
                .frames
                .len()
                .checked_mul(8)
                .and_then(|bytes| remaining.checked_sub(bytes.max(wav.len())))
                .ok_or(TOO_LARGE)?;
            samples.push(PreparedAudio::stage(Arc::new(audio), channels)?);
        }
        PreparedFactoryMosaicPreset::from_user_preset(self.program.clone(), samples)?
            .install(edit, track, None)
    }
}

pub(super) fn is_complete(program: &str) -> bool {
    let mut complete = true;
    let read = map_mosaic_files(program, |file| {
        complete &= file.slot.is_some();
        Ok::<_, SessionError>(None)
    });
    read.is_ok() && complete
}

impl PresetPatch {
    /// Attach a program. A Mosaic preset without one keeps the loaded program.
    pub fn with_mosaic(mut self, mosaic: Arc<MosaicPreset>) -> Option<Self> {
        if self.kind != DeviceKind::Instrument || self.builtin_kind != MOSAIC {
            return None;
        }
        self.mosaic = Some(mosaic);
        Some(self)
    }

    pub fn mosaic(&self) -> Option<&Arc<MosaicPreset>> {
        self.mosaic.as_ref()
    }
}
