// SPDX-License-Identifier: AGPL-3.0-only
// Stem conversion adapted from Nota ClipAi.WriteStem and WavWriter at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::{AnalysisError, Cancellation, Job, Note, Stem, Stems, dsp};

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
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut document = ProjectDocument::new();
    let mut tracks = Vec::new();
    let frames = stems.source_frames;
    let rate = stems.source_sample_rate;
    if frames == 0 || rate == 0 {
        return Err(OutputError::Invalid);
    }
    for stem in Stem::ALL {
        let path = root.join(format!("{}.wav", stem.name()));
        fit_stem(stems, stem, cancellation)?.write_wav(&path)?;
        document = document.with_sample_file(&root, &path)?;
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
    for block in converted.chunks_mut(8192) {
        cancellation.check()?;
        for sample in block.as_flattened_mut() {
            *sample = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round_ties_even() / 8_388_608.0;
        }
    }
    Ok(Audio {
        sample_rate: rate,
        frames: converted,
    })
}
