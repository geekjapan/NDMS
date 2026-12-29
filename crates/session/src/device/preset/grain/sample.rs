// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs::File, path::Path, sync::Arc};

use ndms_media::Audio;
use ndms_project::{MAX_STATE_BYTES, PreparedAudio, PreparedAudioInfo};
use serde_json::Value;

use super::GrainSource;
use crate::{ProjectSession, SampleInstrumentKind, SessionError, TrackId};

const INVALID: SessionError = SessionError::InvalidEdit("invalid Grain preset sample");

#[derive(Clone, Debug, PartialEq)]
pub struct GrainSample {
    pub root_note: u8,
    pub wav: Arc<[u8]>,
}

impl GrainSample {
    pub fn capture(
        session: &ProjectSession,
        track: TrackId,
    ) -> Result<Option<(Self, Option<GrainSource>)>, SessionError> {
        let doc = session.document();
        let index = session
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let instrument = &doc.manifest()["tracks"][index]["instrument"];
        if crate::device::code(instrument, crate::DeviceKind::Instrument)? != 10 {
            return Err(INVALID);
        }
        let sampler = &instrument["sampler"];
        if !sampler.is_null() && !sampler.is_object() {
            return Err(INVALID);
        }
        let reference = match &sampler["sample"] {
            Value::Null => return Ok(None),
            Value::String(path) if path.is_empty() => return Ok(None),
            Value::String(path) => path,
            _ => return Err(INVALID),
        };
        let root_note = match &sampler["rootNote"] {
            Value::Null => 60,
            value => value.as_u64().filter(|note| *note <= 127).ok_or(INVALID)? as u8,
        };
        let receipted = !sampler["ndmsPreparedSample"].is_null();
        if receipted {
            session
                .sample_instrument_info(track, SampleInstrumentKind::Grain)?
                .ok_or(INVALID)?;
        }
        let (audio, channels) =
            if let Some((pcm, channels)) = doc.resident_sample(Path::new(reference)) {
                (Arc::clone(pcm), channels)
            } else {
                let file = File::open(doc.resolve_sample(reference)?)?;
                let (audio, channels) =
                    Audio::read_wav_file_with_decoded_limit(&file, Some(MAX_STATE_BYTES as u64))?;
                (Arc::new(audio), channels)
            };
        if !(1..=PreparedAudio::MAX_VERIFIED_FRAMES).contains(&audio.frames.len()) {
            return Err(INVALID);
        }
        if receipted && doc.prepared_audio(Path::new(reference)).is_none() {
            let info = PreparedAudioInfo::from_pcm(&audio, channels).ok_or(INVALID)?;
            if reference != &ndms_project::sample_reference(&info.digest) {
                return Err(INVALID);
            }
        }
        let mut wav = Vec::new();
        audio.write_wav_to(&mut wav, channels)?;
        Ok(Some((
            Self {
                root_note,
                wav: wav.into(),
            },
            GrainSource::from_sampler(sampler),
        )))
    }
}

pub(crate) enum GrainInput<'a> {
    Factory(GrainSource),
    Embedded(&'a GrainSample, Option<GrainSource>),
}

impl GrainInput<'_> {
    pub(crate) fn prepare(self) -> Result<(PreparedAudio, u8, Option<GrainSource>), SessionError> {
        match self {
            Self::Factory(source) => {
                let (asset, root) = source.prepare()?;
                Ok((asset, root, Some(source)))
            }
            Self::Embedded(sample, source) => {
                if sample.root_note > 127 || sample.wav.len() > MAX_STATE_BYTES {
                    return Err(INVALID);
                }
                let (audio, channels) =
                    Audio::read_wav_bytes_with_decoded_limit(&sample.wav, MAX_STATE_BYTES as u64)?;
                if audio.frames.len() > PreparedAudio::MAX_VERIFIED_FRAMES {
                    return Err(INVALID);
                }
                let asset = PreparedAudio::stage(Arc::new(audio), channels)?;
                let source = source
                    .filter(|id| PreparedAudioInfo::from_pcm(&id.pcm(), 2) == Some(asset.info()));
                Ok((asset, sample.root_note, source))
            }
        }
    }
}
