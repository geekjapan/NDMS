// SPDX-License-Identifier: AGPL-3.0-only
// Sampler preset capture and replacement follow Nota SamplerPresetSource.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, path::Path, sync::Arc};

use ndms_instruments::{SamplerProgram, sampler_editor_program, sampler_program_state};
use ndms_media::Audio;
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, PreparedAudioInfo};
use serde_json::Value;

use super::{PresetPatch, UNSUPPORTED, read_node};
use crate::device::{code, get, read_native_state_with_limit, store_sampler_state};
use crate::edit::Candidate;
use crate::identity::DevicePosition;
use crate::prepared_sample::InstrumentSample;
use crate::{DeviceKind, ProjectSession, SampleInstrumentKind, SessionError, TrackId};

const INVALID: SessionError = SessionError::InvalidEdit("invalid Sampler preset");
pub const MAX_SAMPLER_STATE_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct SamplerSource {
    pub name: String,
    pub root_note: u8,
    pub wav: Arc<[u8]>,
}

impl SamplerSource {
    /// The name that a project shows for a sample from elsewhere. File names stay out of it.
    pub fn display_label(name: &str) -> String {
        let shown = crate::prepared_sample::validate_name(name).is_ok();
        if shown { name } else { "Sample 1" }.into()
    }

    fn capture(
        session: &ProjectSession,
        track: TrackId,
        sampler: &Value,
    ) -> Result<Option<Self>, SessionError> {
        let reference = match &sampler["sample"] {
            Value::Null => return Ok(None),
            Value::String(path) if path.is_empty() => return Ok(None),
            Value::String(path) => path,
            _ => return Err(INVALID),
        };
        let doc = session.document();
        let approved = if sampler["ndmsPreparedSample"].is_null() {
            None
        } else {
            session.sample_instrument_info(track, SampleInstrumentKind::Sampler)?
        };
        let root_note = match &sampler["rootNote"] {
            Value::Null => 60,
            value => value.as_u64().filter(|note| *note <= 127).ok_or(INVALID)? as u8,
        };
        let (audio, channels) =
            if let Some((pcm, channels)) = doc.resident_sample(Path::new(reference)) {
                (Arc::clone(pcm), channels)
            } else {
                let file = File::open(doc.resolve_sample(reference)?)?;
                let (audio, channels) =
                    Audio::read_wav_file_with_decoded_limit(&file, Some(MAX_STATE_BYTES as u64))?;
                (Arc::new(audio), channels)
            };
        if !(1..=PreparedAudio::MAX_VERIFIED_FRAMES).contains(&audio.frames.len())
            || !(1..=768_000).contains(&audio.sample_rate)
        {
            return Err(INVALID);
        }
        if approved.is_some() && doc.prepared_audio(Path::new(reference)).is_none() {
            let info = PreparedAudioInfo::from_pcm(&audio, channels).ok_or(INVALID)?;
            if reference != &ndms_project::sample_reference(&info.digest) {
                return Err(INVALID);
            }
        }
        let mut wav = Vec::new();
        audio.write_wav_to(&mut wav, channels)?;
        Ok(Some(Self {
            name: approved.map_or_else(|| "Sample 1".into(), |info| info.name),
            root_note,
            wav: wav.into(),
        }))
    }

    pub(crate) fn decode(&self) -> Result<(Audio, u16), SessionError> {
        if self.root_note > 127 || self.wav.len() > MAX_STATE_BYTES {
            return Err(INVALID);
        }
        let (audio, channels) =
            Audio::read_wav_bytes_with_decoded_limit(&self.wav, MAX_STATE_BYTES as u64)?;
        if !(1..=PreparedAudio::MAX_VERIFIED_FRAMES).contains(&audio.frames.len())
            || !(1..=768_000).contains(&audio.sample_rate)
        {
            return Err(INVALID);
        }
        Ok((audio, channels))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SamplerPreset {
    pub state: Arc<[u8]>,
    pub source: Option<SamplerSource>,
}

impl SamplerPreset {
    pub fn capture(session: &ProjectSession, track: TrackId) -> Result<Self, SessionError> {
        let instrument = read_node(session, track, DeviceKind::Instrument, 0).ok_or(UNSUPPORTED)?;
        if code(instrument, DeviceKind::Instrument)? != 1 {
            return Err(UNSUPPORTED);
        }
        let sampler = &instrument["sampler"];
        let state = read_native_state_with_limit(
            session.document(),
            instrument,
            MAX_SAMPLER_STATE_BYTES as u64,
        )?;
        let state = state.as_deref().filter(|bytes| !bytes.is_empty());
        if let Some(bytes) = state {
            SamplerProgram::validate_state(bytes)?;
        }
        let program = sampler_editor_program(sampler, state)?;
        Ok(Self {
            state: sampler_program_state(sampler, state, &program)?.into(),
            source: SamplerSource::capture(session, track, sampler)?,
        })
    }

    /// Read the state of a preset file over the file's named controls. The state wins, as in
    /// SamplerPresetSource.cs:37-51.
    pub fn read(
        named: &PresetPatch,
        state: &[u8],
        source: Option<SamplerSource>,
    ) -> Result<Self, SessionError> {
        let defaults = ndms_instruments::sampler_parameter_values(&Value::Null)?;
        if (named.kind, named.builtin_kind) != (DeviceKind::Instrument, 1)
            || named.values.len() != defaults.len()
        {
            return Err(INVALID);
        }
        let values: Vec<_> = named
            .values
            .iter()
            .zip(defaults)
            .map(|(value, default)| value.unwrap_or(default))
            .collect();
        let preset = Self {
            state: ndms_instruments::sampler_preset_state(&values, state)?.into(),
            source,
        };
        preset.patch().ok_or(INVALID)?;
        if let Some(source) = &preset.source {
            source.decode()?;
        }
        Ok(preset)
    }

    pub fn patch(&self) -> Option<PresetPatch> {
        if self.state.len() > MAX_SAMPLER_STATE_BYTES {
            return None;
        }
        let mut controls = ndms_instruments::sampler_parameter_values(&Value::Null).ok()?;
        let (_, count) = SamplerProgram::decode(&self.state, &mut controls).ok()?;
        if count != controls.len() {
            return None;
        }
        let values = controls.into_iter().map(Some).collect();
        let mut patch = PresetPatch::controls_only(DeviceKind::Instrument, 1, values);
        patch.sampler = Some(self.clone());
        Some(patch)
    }

    pub(super) fn apply(
        &self,
        edit: &mut Candidate<'_>,
        pos: DevicePosition,
    ) -> Result<(), SessionError> {
        if let Some(source) = &self.source {
            let (audio, channels) = source.decode()?;
            let asset = PreparedAudio::stage(Arc::new(audio), channels)?;
            let track = edit.ids.0[pos.track].id;
            InstrumentSample::new(
                SampleInstrumentKind::Sampler,
                asset,
                source.root_note,
                source.name.clone(),
            )
            .install(edit, track)?;
        }
        store_sampler_state(edit, pos, &self.state)?;
        ndms_instruments::Instrument::prepare_with_state(
            &edit.document,
            get(edit, pos),
            Some(&self.state),
            48_000,
        )?;
        Ok(())
    }
}
