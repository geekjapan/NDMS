// SPDX-License-Identifier: AGPL-3.0-only
// Track capture behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;
use std::sync::{Arc, atomic::AtomicBool};

use ndms_engine::{RenderError, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;

use crate::{ExportError, ExportOptions, Offline, check_cancel};

/// Capture exact stereo frames after track inserts and before the track fader.
/// The project and its live transport are independent of this capture.
pub fn bounce_range(
    doc: &ProjectDocument,
    track: usize,
    range: Range<u64>,
    sample_rate: u32,
    cancel: &AtomicBool,
) -> Result<Audio, ExportError> {
    capture(doc, track, range, sample_rate, cancel)
}

/// An uncommitted frozen playback snapshot. The original document remains editable.
#[derive(Debug)]
pub struct FrozenTrack {
    original: ProjectDocument,
    track: usize,
    audio: Arc<Audio>,
}

impl FrozenTrack {
    pub fn audio(&self) -> &Audio {
        &self.audio
    }

    /// Replays the captured samples through the original fader, pan and routing.
    pub fn prepare(&self, sample_rate: u32) -> Result<Renderer, RenderError> {
        Renderer::prepare_frozen(
            &self.original,
            sample_rate,
            self.track,
            Arc::clone(&self.audio),
        )
    }

    pub fn unfreeze(self) -> ProjectDocument {
        self.original
    }
}

/// Freeze from frame zero through the requested end, plus Nota's two-second DSP tail.
pub fn freeze_track(
    doc: &ProjectDocument,
    track: usize,
    end_frame: u64,
    sample_rate: u32,
    cancel: &AtomicBool,
) -> Result<FrozenTrack, ExportError> {
    if end_frame == 0 {
        return Err(ExportError::Invalid("freeze range is empty"));
    }
    let end = end_frame
        .checked_add(u64::from(sample_rate) * 2)
        .ok_or(ExportError::Invalid(
            "freeze range exceeds the timeline limit",
        ))?;
    let audio = capture(doc, track, 0..end, sample_rate, cancel)?;
    Ok(FrozenTrack {
        original: doc.clone(),
        track,
        audio: Arc::new(audio),
    })
}

fn capture(
    doc: &ProjectDocument,
    track: usize,
    range: Range<u64>,
    sample_rate: u32,
    cancel: &AtomicBool,
) -> Result<Audio, ExportError> {
    check_cancel(cancel)?;
    let track_value = doc.manifest()["tracks"]
        .get(track)
        .ok_or(ExportError::Invalid("track index is outside the project"))?;
    if !matches!(track_value["type"].as_i64().unwrap_or(0), 0 | 1) {
        return Err(ExportError::Invalid(
            "capture requires an audio or instrument track",
        ));
    }
    if range.is_empty() {
        return Err(ExportError::Invalid("capture range is empty or inverted"));
    }
    let options = ExportOptions {
        sample_rate,
        range: Some(range),
        ..ExportOptions::default()
    };
    let mut render = Offline::new(doc, &options, cancel)?;
    let len = usize::try_from(render.len())
        .map_err(|_| ExportError::Invalid("capture exceeds the addressable frame count"))?;
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(len)
        .map_err(RenderError::OutputAllocation)?;
    let mut scratch = vec![[0.0; 2]; options.block_size];
    render.render_blocks(|renderer, output| {
        let tap = &mut scratch[..output.len()];
        renderer.process_track_tap(output, track, tap)?;
        frames.extend_from_slice(tap);
        Ok(())
    })?;
    Ok(Audio {
        sample_rate,
        frames,
    })
}
