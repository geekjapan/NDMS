// SPDX-License-Identifier: AGPL-3.0-only
// Stem conversion adapted from Nota ClipAi.WriteStem and WavWriter at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    io::{Seek, SeekFrom},
    ops::Range,
    path::Path,
};

use ndms_media::{Audio, WavReader};
use ndms_project::{ProjectDocument, StreamedAudio};
use serde_json::json;

use crate::{AnalysisError, Cancellation, Job, Note, Stage, Stem, Stems, TensorRunner, dsp, stems};

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error(transparent)]
    Analysis(#[from] AnalysisError),
    #[error(transparent)]
    Project(#[from] ndms_project::ProjectError),
    #[error(transparent)]
    Save(#[from] ndms_storage::SaveError),
    #[error(transparent)]
    Audio(#[from] ndms_media::MediaError),
    #[error("could not stage separated tracks: {0}")]
    Staging(#[from] std::io::Error),
    #[error("invalid or empty analysis result")]
    Invalid,
}

/// Create an editable instrument clip on a 120 BPM timeline. The input uses seconds.
pub fn save_transcription(
    notes: &[Note],
    destination: &Path,
    cancellation: &Cancellation,
) -> Result<ProjectDocument, OutputError> {
    cancellation.check()?;
    if notes.is_empty() {
        return Err(OutputError::Invalid);
    }
    let mut events = Vec::with_capacity(notes.len());
    let mut end = 0.0_f64;
    for note in notes {
        cancellation.check()?;
        let start = note.start_seconds * 2.0;
        let stop = note.end_seconds * 2.0;
        if !start.is_finite()
            || !stop.is_finite()
            || start < 0.0
            || stop <= start
            || note.midi > 127
            || !(0.0..=1.0).contains(&note.amplitude)
        {
            return Err(OutputError::Invalid);
        }
        end = end.max(stop);
        events.push(json!({
            "pitch": note.midi, "start": start, "length": stop - start,
            "velocity": note.amplitude,
        }));
    }
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([{
        "name": "Transcription", "type": 1, "instrument": {"kind": 6},
        "midiClips": [{"startBeat": 0, "lengthBeats": end, "active": true}]
    }]);
    manifest["tracks"][0]["midiClips"][0]["notes"] = events.into();
    let document = document.with_manifest(manifest)?;
    cancellation.check()?;
    Ok(ndms_storage::save_as(&document, destination)?)
}

/// Stage all four tracks privately. The only publication is the final Save As.
pub fn save_stems(
    stems: &Stems,
    destination: &Path,
    cancellation: &Cancellation,
) -> Result<ProjectDocument, OutputError> {
    cancellation.check()?;
    let mut assets = Vec::with_capacity(4);
    for stem in Stem::ALL {
        let block = fit_stem(stems, stem, cancellation)?;
        assets.push(StreamedAudio::stage_wav_with(
            |file| -> Result<(), OutputError> {
                block.write_wav_to(file, 2)?;
                Ok(())
            },
        )?);
    }
    let assets = assets.try_into().map_err(|_| OutputError::Invalid)?;
    save_streamed_stems(&assets, destination, cancellation)
}

pub fn save_streamed_stems(
    assets: &[StreamedAudio; 4],
    destination: &Path,
    cancellation: &Cancellation,
) -> Result<ProjectDocument, OutputError> {
    let mut document = ProjectDocument::new();
    let mut tracks = Vec::new();
    let frames = assets[0].source().frames;
    let rate = assets[0].source().sample_rate;
    for (stem, asset) in Stem::ALL.into_iter().zip(assets) {
        cancellation.check()?;
        let source = asset.source();
        if frames == 0
            || source.frames != frames
            || source.sample_rate != rate
            || source.channels != 2
        {
            return Err(OutputError::Invalid);
        }
        asset.check_backing()?;
        document = document.with_staged_streamed_audio(asset.clone());
        let path = asset.path();
        tracks.push(json!({
            "type": 0, "name": stem.name(), "volume": 1.0,
            "audioClips": [{"sample": path.to_str().ok_or(OutputError::Invalid)?,
                "active": true, "startBeat": 0, "sourceOffsetFrames": 0,
                "lengthFrames": frames, "gain": 1.0}],
        }));
    }
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks.into();
    let document = document.with_manifest(manifest)?;
    cancellation.check()?;
    Ok(ndms_storage::save_as(&document, destination)?)
}

/// Convert a model stem back to the exact source-region frame count.
pub fn fit_stem(
    stems: &Stems,
    stem: Stem,
    cancellation: &Cancellation,
) -> Result<Audio, OutputError> {
    cancellation.check()?;
    let frames = stems.source_frames;
    let rate = stems.source_sample_rate;
    if frames == 0 || rate == 0 {
        return Err(OutputError::Invalid);
    }
    let expected = (frames as f64 * (44_100.0 / f64::from(rate))).round_ties_even() as usize;
    let audio = stems.get(stem);
    if expected == 0 || expected != audio.frames.len() || audio.sample_rate != 44_100 {
        return Err(OutputError::Invalid);
    }
    // Match the original PCM24 intermediate before Nota stores imported samples as float.
    let mut converted = dsp::convert(
        audio,
        rate,
        |frame| frame,
        &mut Job {
            cancellation,
            progress: &mut |_| {},
        },
    )?;
    converted
        .try_reserve(frames.saturating_sub(converted.len()))
        .map_err(|_| AnalysisError::TooLarge)?;
    converted.resize(frames, [0.0; 2]);
    quantize(&mut converted, cancellation)?;
    Ok(Audio {
        sample_rate: rate,
        frames: converted,
    })
}

fn quantize(frames: &mut [[f32; 2]], cancellation: &Cancellation) -> Result<(), AnalysisError> {
    for block in frames.chunks_mut(8192) {
        cancellation.check()?;
        for sample in block.as_flattened_mut() {
            *sample = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round_ties_even() / 8_388_608.0;
        }
    }
    Ok(())
}

/// Separate one region in source order. Only complete, source-length files leave this function.
pub fn separate_wav(
    reader: &mut WavReader,
    region: Range<usize>,
    model: &mut impl TensorRunner,
    job: &mut Job<'_>,
) -> Result<[StreamedAudio; 4], OutputError> {
    let rate = reader.sample_rate();
    let frames = reader.len();
    Audio::write_wav_header(std::io::sink(), rate, frames, 2)?;
    let mut signal = dsp::ConvertedWav::new(reader, region.clone(), stems::RATE)?;
    let len = signal.len;
    if len == 0 {
        return Err(OutputError::Invalid);
    }
    let mut files = Vec::with_capacity(4);
    for _ in Stem::ALL {
        job.cancellation.check()?;
        let mut file = tempfile::tempfile()?;
        Audio::write_wav_header(&mut file, stems::RATE, len, 2)?;
        files.push(file);
    }
    let mut silent = true;
    stems::separate_blocks(
        len,
        |range, cancel| signal.read(range, |f| f, cancel),
        model,
        job,
        |index, _, block| {
            silent = false;
            block
                .write_wav_pcm(&mut files[index], 2)
                .map_err(|_| AnalysisError::Audio("could not write separated audio"))
        },
    )?;
    let mut assets = Vec::with_capacity(4);
    for (index, mut file) in files.into_iter().enumerate() {
        job.cancellation.check()?;
        let mut model_audio = if silent {
            None
        } else {
            file.rewind()?;
            Some(WavReader::open(file)?)
        };
        let asset = StreamedAudio::stage_wav_with(|out| -> Result<(), OutputError> {
            Audio::write_wav_header(&mut *out, rate, frames, 2)?;
            // Unwritten parts of this new file are silent and keep the original trim coordinates.
            let header = out.stream_position()?;
            out.set_len(header + frames as u64 * 8)?;
            out.seek(SeekFrom::Start(header + region.start as u64 * 8))?;
            if let Some(reader) = &mut model_audio {
                let mut fitted = dsp::ConvertedWav::new(reader, 0..len, rate)?;
                let count = region.len().min(fitted.len);
                for start in (0..count).step_by(32768) {
                    job.report(
                        Stage::Decode,
                        index * region.len() + start,
                        4 * region.len(),
                    )?;
                    let end = (start + 32768).min(count);
                    let mut block = Audio {
                        sample_rate: rate,
                        frames: fitted.read(start..end, |f| f, job.cancellation)?,
                    };
                    quantize(&mut block.frames, job.cancellation)?;
                    block.write_wav_pcm(&mut *out, 2)?;
                }
            }
            Ok(())
        })?;
        assets.push(asset);
    }
    job.report(Stage::Decode, 4 * region.len(), 4 * region.len())?;
    assets.try_into().map_err(|_| OutputError::Invalid)
}
