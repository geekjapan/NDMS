// SPDX-License-Identifier: AGPL-3.0-only
// Source-span staging adapted from Nota ClipAi at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ops::Range, path::Path};

use ndms_analysis::{AnalysisError, Job, Model, OutputError, Progress, Stage, separate_wav};
use ndms_media::WavReader;
use ndms_project::StreamedAudio;
use ndms_session::{AudioAnalysisEdit, AudioClipAnalysis, warped_audio_length};

use super::{
    jobs::open_model,
    mcp::{ClipError, open_clip_audio},
};

pub(super) const MAX_STEM_SECONDS: u64 = 600;

pub(super) fn separate_region(
    reader: &mut WavReader,
    range: Range<usize>,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<[StreamedAudio; 4], AnalysisError> {
    let mut session = open_model(Model::HtDemucs, folder, job)?;
    separate_wav(reader, range, &mut session, job).map_err(|error| match error {
        OutputError::Analysis(error) => error,
        _ => AnalysisError::Audio("could not stage the separated stem audio"),
    })
}

pub(super) fn separate_clip(
    source: AudioClipAnalysis,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<AudioAnalysisEdit, ClipError> {
    #[cfg(test)]
    if folder == Path::new(super::mcp::tests::SCRIPT_FIXTURE) {
        return tests::prepare_clip_stems(source, job, |audio, _| {
            Ok(tests::synthetic_stems(audio))
        });
    }
    process_region(source, job, |reader, range, job| {
        separate_region(reader, range, folder, job).map_err(Into::into)
    })
}

fn process_region(
    source: AudioClipAnalysis,
    job: &mut Job<'_>,
    separate: impl FnOnce(
        &mut WavReader,
        Range<usize>,
        &mut Job<'_>,
    ) -> Result<[StreamedAudio; 4], ClipError>,
) -> Result<AudioAnalysisEdit, ClipError> {
    let mut reader = open_clip_audio(&source, job)?;
    let frames = reader.len();
    if frames > ((u32::MAX - 36) / 8) as usize {
        return Err(AnalysisError::TooLarge.into());
    }
    let rate = reader.sample_rate() as usize;
    let clip = source.clip();
    let range = if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
        warped_audio_length(clip, Some(frames as u64))
            .map_err(|_| ClipError::InvalidInput("the clip has invalid warp timing"))?;
        0..frames
    } else {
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
        // Give the model context while keeping the input in original source order.
        start.saturating_sub(rate)..end.saturating_add(rate).min(frames)
    };
    if range.len() > MAX_STEM_SECONDS as usize * rate {
        return Err(ClipError::InvalidInput(
            "split the clip so the audio including context is at most 10 minutes long",
        ));
    }
    if range.len() < rate.div_ceil(10) {
        return Err(ClipError::InvalidInput("the clip is too short to separate"));
    }
    (job.progress)(Progress {
        stage: Stage::PrepareAudio,
        completed: 0,
        total: range.len() as u64,
    });
    job.cancellation.check()?;
    let assets = separate(&mut reader, range, job)?;
    job.cancellation.check()?;
    source
        .prepare_stems(assets)
        .map_err(|_| AnalysisError::Audio("could not prepare the four stem tracks").into())
}

#[cfg(test)]
pub(super) mod tests;
