// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic presets carry their program text, as in Nota PresetService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::BTreeMap, fmt::Write, fs::File, path::Path, sync::Arc};

use ndms_instruments::{MOSAIC_SAMPLE_PREFIX, mosaic_program_summary, mosaic_program_text};
use ndms_media::Audio;
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, ProjectDocument};

use super::{PresetPatch, UNSUPPORTED, read_node};
use crate::device::{code, read_native_state_from};
use crate::edit::Candidate;
use crate::mosaic_authoring::{MOSAIC, PreparedFactoryMosaicPreset};
use crate::{DeviceKind, ProjectSession, SessionError, TrackId};

const EXTERNAL: SessionError =
    SessionError::InvalidEdit("Mosaic preset needs samples imported into the project");
const LIMIT: SessionError = SessionError::InvalidEdit("Mosaic preset exceeds its size limit");

/// A program whose `file` records name `bundleSample:N`, where N indexes the WAV files.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MosaicPreset {
    pub program: String,
    pub samples: Vec<Vec<u8>>,
}

/// Rewrite each bundled sample number. Imported files and SoundFonts are not portable.
pub(super) fn remap_program(
    program: &str,
    external: SessionError,
    slot: &mut impl FnMut(usize) -> Result<usize, SessionError>,
) -> Result<String, SessionError> {
    mosaic_program_summary(program)?;
    let mut rewritten = String::with_capacity(program.len());
    for line in program.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("file") {
            writeln!(rewritten, "{line}").unwrap();
            continue;
        }
        let index = fields
            .next()
            .and_then(|reference| reference.strip_prefix(MOSAIC_SAMPLE_PREFIX))
            .and_then(|index| index.parse().ok());
        let Some(index) = index.filter(|_| !fields.clone().any(|field| field.starts_with("sf2=")))
        else {
            return Err(external);
        };
        write!(rewritten, "file {MOSAIC_SAMPLE_PREFIX}{}", slot(index)?).unwrap();
        for field in fields {
            write!(rewritten, " {field}").unwrap();
        }
        rewritten.push('\n');
    }
    Ok(rewritten)
}

/// Decode one project sample and return a self-contained WAV file.
pub(super) fn embed_sample(
    document: &ProjectDocument,
    reference: &str,
    remaining: &mut usize,
    limit: SessionError,
) -> Result<Vec<u8>, SessionError> {
    let (audio, channels) =
        if let Some((audio, channels)) = document.resident_sample(Path::new(reference)) {
            (Arc::clone(audio), channels)
        } else {
            let file = File::open(document.resolve_sample(reference)?)?;
            let (audio, channels) =
                Audio::read_wav_file_with_decoded_limit(&file, Some(*remaining as u64))?;
            (Arc::new(audio), channels)
        };
    let left = audio
        .frames
        .len()
        .checked_mul(8)
        .and_then(|bytes| bytes.checked_add(44))
        .and_then(|size| remaining.checked_sub(size));
    let Some(left) = left else {
        return Err(limit);
    };
    *remaining = left;
    let mut wav = Vec::new();
    audio.write_wav_to(&mut wav, channels)?;
    Ok(wav)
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
        let mut remaining = MAX_STATE_BYTES.checked_sub(program.len()).ok_or(LIMIT)?;
        let mut samples = Vec::new();
        let mut slots = BTreeMap::new();
        let program = remap_program(program, EXTERNAL, &mut |slot| {
            if let Some(&index) = slots.get(&slot) {
                return Ok(index);
            }
            let reference = node["mosaicSamples"][slot]["sample"]
                .as_str()
                .ok_or(EXTERNAL)?;
            samples.push(embed_sample(document, reference, &mut remaining, LIMIT)?);
            slots.insert(slot, samples.len() - 1);
            Ok(samples.len() - 1)
        })?;
        Ok(Some(Self { program, samples }))
    }

    pub(super) fn apply(
        &self,
        edit: &mut Candidate<'_>,
        track: TrackId,
    ) -> Result<(), SessionError> {
        let mut remaining = MAX_STATE_BYTES
            .checked_sub(self.program.len())
            .ok_or(LIMIT)?;
        let mut samples = Vec::with_capacity(self.samples.len());
        for wav in &self.samples {
            if wav.len() > remaining {
                return Err(LIMIT);
            }
            let (audio, channels) =
                Audio::read_wav_bytes_with_decoded_limit(wav, remaining as u64)?;
            remaining = audio
                .frames
                .len()
                .checked_mul(8)
                .and_then(|bytes| remaining.checked_sub(bytes.max(wav.len())))
                .ok_or(LIMIT)?;
            samples.push(PreparedAudio::stage(Arc::new(audio), channels)?);
        }
        PreparedFactoryMosaicPreset::from_import(self.program.clone(), samples, Vec::new())?
            .install(edit, track, None)
    }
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
