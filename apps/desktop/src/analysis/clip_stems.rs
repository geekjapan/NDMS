// SPDX-License-Identifier: AGPL-3.0-only
// Source-span staging adapted from Nota ClipAi at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{path::Path, sync::Arc};

use ndms_analysis::{
    AnalysisError, Job, Model, OutputError, Progress, Stage, Stem, Stems, fit_stem,
};
use ndms_media::Audio;
use ndms_project::PreparedAudio;
use ndms_session::{AudioAnalysisEdit, AudioClipAnalysis, warped_audio_length};

use super::{
    jobs::{MAX_SECONDS, Output, run_model},
    mcp::{ClipError, open_clip_audio, read_clip_frames},
};

pub(super) fn separate_clip(
    source: AudioClipAnalysis,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<AudioAnalysisEdit, ClipError> {
    prepare_clip_stems(source, job, |audio, job| {
        let Output::Stems(stems) = run_model(Model::HtDemucs, audio, folder, job)? else {
            unreachable!("HTDemucs returns four stems");
        };
        Ok(stems)
    })
}

fn prepare_clip_stems(
    source: AudioClipAnalysis,
    job: &mut Job<'_>,
    separate: impl FnOnce(&Audio, &mut Job<'_>) -> Result<Stems, AnalysisError>,
) -> Result<AudioAnalysisEdit, ClipError> {
    let mut reader = open_clip_audio(&source, job)?;
    let frames = reader.len();
    if frames > PreparedAudio::MAX_VERIFIED_FRAMES {
        return Err(AnalysisError::TooLarge.into());
    }
    let rate = reader.sample_rate() as usize;
    let clip = source.clip();
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
    if !(0.0..frames as f64).contains(&offset) {
        return Err(ClipError::InvalidInput(
            "the clip has no audio in its source range",
        ));
    }
    let start = offset as usize;
    let length = clip["lengthFrames"].as_u64().unwrap_or(0);
    let end = if length == 0 {
        frames
    } else {
        frames.min(start.saturating_add(usize::try_from(length).unwrap_or(usize::MAX)))
    };
    let range = if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
        warped_audio_length(clip, Some(frames as u64))
            .map_err(|_| ClipError::InvalidInput("the clip has invalid warp timing"))?;
        0..frames
    } else {
        // Give the model context while keeping the input in original source order.
        start.saturating_sub(rate)..end.saturating_add(rate).min(frames)
    };
    if end - start > MAX_SECONDS as usize * rate || range.len() > (MAX_SECONDS as usize + 2) * rate
    {
        return Err(ClipError::InvalidInput(
            "the clip exceeds the stem separation length limit",
        ));
    }
    if range.len() < rate / 10 {
        return Err(ClipError::InvalidInput("the clip is too short to separate"));
    }
    (job.progress)(Progress {
        stage: Stage::PrepareAudio,
        completed: 0,
        total: range.len() as u64,
    });
    let audio = read_clip_frames(&mut reader, range.clone(), job)?;
    let stems = separate(&audio, job)?;
    if stems.source_frames != range.len() || stems.source_sample_rate != audio.sample_rate {
        return Err(
            AnalysisError::Audio("the separated stems do not match the source audio").into(),
        );
    }
    drop(audio);

    let mut assets = Vec::with_capacity(Stem::ALL.len());
    for stem in Stem::ALL {
        let mut audio = fit_stem(&stems, stem, job.cancellation).map_err(|error| match error {
            OutputError::Analysis(error) => error,
            _ => AnalysisError::Audio("could not fit a separated stem to its source range"),
        })?;
        // Keep every authored frame coordinate valid, including later trim edits.
        audio
            .frames
            .try_reserve_exact(frames - range.len())
            .map_err(|_| AnalysisError::TooLarge)?;
        audio.frames.resize(frames, [0.0; 2]);
        audio.frames.copy_within(..range.len(), range.start);
        audio.frames[..range.start].fill([0.0; 2]);
        job.cancellation.check()?;
        assets.push(
            PreparedAudio::stage(Arc::new(audio), 2)
                .map_err(|_| AnalysisError::Audio("could not stage the separated stem audio"))?,
        );
    }
    job.cancellation.check()?;
    source
        .prepare_stems(assets.try_into().expect("four separated stems"))
        .map_err(|_| AnalysisError::Audio("could not prepare the four stem tracks").into())
}

#[cfg(test)]
pub(super) mod tests;
