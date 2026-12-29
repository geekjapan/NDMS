// SPDX-License-Identifier: AGPL-3.0-only
// Track capture behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;
use std::sync::{Arc, atomic::AtomicBool};

use ndms_engine::{RenderError, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;

use crate::{ExportError, ExportOptions, ExportRenderer, Offline, check_cancel};

/// Capture exact stereo frames after track inserts and before the track fader.
/// The project and its live transport are independent of this capture.
pub fn bounce_range(
    doc: &ProjectDocument,
    track: usize,
    range: Range<u64>,
    sample_rate: u32,
    cancel: &AtomicBool,
) -> Result<Audio, ExportError> {
    let options = capture_options(doc, track, range, sample_rate, cancel)?;
    let render = Offline::new(doc, &options, cancel)?;
    capture(
        render,
        |_, _| {},
        |renderer, output, tap| renderer.process_offline_track_tap(output, track, tap),
    )
}

/// Paste Bounced Audio seeks to the selection and chases held notes on a fresh graph.
/// The returned PCM includes the chain's delay and stops at the selected end.
pub fn bounce_range_with_progress<R: FreezeRenderer>(
    doc: &ProjectDocument,
    track: usize,
    range: Range<u64>,
    sample_rate: u32,
    cancel: &AtomicBool,
    mut prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    mut progress: impl FnMut(u64, u64),
) -> Result<Audio, ExportError> {
    let start = range.start;
    let options = capture_options(doc, track, range, sample_rate, cancel)?;
    let mut render = Offline::with_renderer(doc, &options, cancel, &mut prepare)?;
    render.renderer.prepare_freeze(track)?;
    let pipeline = render.renderer.pipeline_frames(track);
    render.range.end += pipeline as u64;
    if start != 0 {
        render.renderer.seek_capture(start)?;
    }
    if render.renderer.position() != start {
        return Err(ExportError::Invalid(
            "could not seek to the bounce selection",
        ));
    }
    let mut audio = capture(
        render,
        |done, end| progress(done.saturating_sub(start), end - start),
        |renderer, output, tap| renderer.freeze_block(output, track, tap),
    )?;
    audio.frames.drain(..pipeline);
    Ok(audio)
}

/// An uncommitted frozen playback snapshot. The original document remains editable.
#[derive(Debug)]
pub struct FrozenTrack {
    original: ProjectDocument,
    track: usize,
    latency: usize,
    audio: Arc<Audio>,
    /// The end of the print that plug-in workers still held when `audio` was full.
    late: Vec<[f32; 2]>,
}

impl FrozenTrack {
    pub fn audio(&self) -> &Audio {
        &self.audio
    }

    /// Replays the captured samples through the original fader, pan and routing.
    pub fn prepare(&self, sample_rate: u32) -> Result<Renderer, RenderError> {
        let (audio, latency) =
            ndms_engine::freeze_blob::capture_at_rate(&self.audio, self.latency, sample_rate)?;
        Renderer::prepare_frozen_tracks_with_latency(
            &self.original,
            sample_rate,
            [(self.track, audio, latency)],
        )
    }

    pub fn into_state(self) -> Result<ndms_engine::freeze_blob::FrozenState, ExportError> {
        Ok(ndms_engine::freeze_blob::FrozenState::capture(
            self.original.manifest(),
            Arc::unwrap_or_clone(self.audio),
            self.latency,
        )?)
    }

    /// The audio for a plain clip. As in Nota, the clip keeps the latency that plug-ins report,
    /// because it has no compensation of its own. The time that workers add is left out.
    pub fn into_audio(self) -> Arc<Audio> {
        if self.late.is_empty() {
            return self.audio;
        }
        let mut audio = Arc::unwrap_or_clone(self.audio);
        audio.frames.drain(..self.late.len());
        audio.frames.extend(self.late);
        Arc::new(audio)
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
    freeze_track_with_progress(
        doc,
        track,
        end_frame,
        sample_rate,
        cancel,
        crate::prepare_renderer,
        |_, _| {},
    )
}

/// Render one track with its own offline graph. Nothing is staged until the entire capture succeeds.
pub fn freeze_track_with_progress<R: FreezeRenderer>(
    doc: &ProjectDocument,
    track: usize,
    end_frame: u64,
    sample_rate: u32,
    cancel: &AtomicBool,
    mut prepare: impl FnMut(&ProjectDocument, u32) -> Result<R, ExportError>,
    progress: impl FnMut(u64, u64),
) -> Result<FrozenTrack, ExportError> {
    if end_frame == 0 {
        return Err(ExportError::Invalid("freeze range is empty"));
    }
    let end = end_frame
        .checked_add(u64::from(sample_rate) * 2)
        .ok_or(ExportError::Invalid(
            "freeze range exceeds the timeline limit",
        ))?;
    let options = capture_options(doc, track, 0..end, sample_rate, cancel)?;
    let row = &doc.manifest()["tracks"][track];
    if !row["frozenState"].is_null() {
        return Err(ExportError::Invalid(
            "an already frozen track cannot be frozen",
        ));
    }
    let mut render = Offline::with_renderer(doc, &options, cancel, &mut prepare)?;
    let latency = render.renderer.prepare_freeze(track)?;
    let end = render.len() as usize;
    render.range.end += render.renderer.pipeline_frames(track) as u64;
    let mut audio = capture(render, progress, |renderer, output, tap| {
        renderer.freeze_block(output, track, tap)
    })?;
    let late = audio.frames.split_off(end);
    Ok(FrozenTrack {
        original: doc.clone(),
        track,
        latency,
        audio: Arc::new(audio),
        late,
    })
}

fn capture_options(
    doc: &ProjectDocument,
    track: usize,
    range: Range<u64>,
    sample_rate: u32,
    cancel: &AtomicBool,
) -> Result<ExportOptions, ExportError> {
    check_cancel(cancel)?;
    let track_value = doc.manifest()["tracks"]
        .get(track)
        .ok_or(ExportError::Invalid("track index is outside the project"))?;
    if !matches!(track_value["type"].as_i64().unwrap_or(0), 0 | 1) {
        return Err(ExportError::Invalid(
            "capture requires an audio or instrument track",
        ));
    }
    if track_value["instrument"]["kind"] == 19 || track_value["instrument"]["builtinKind"] == 19 {
        return Err(ExportError::Invalid(
            "an external MIDI instrument cannot be captured",
        ));
    }
    if range.is_empty() {
        return Err(ExportError::Invalid("capture range is empty or inverted"));
    }
    Ok(ExportOptions {
        sample_rate,
        range: Some(range),
        ..ExportOptions::default()
    })
}

fn capture<R: ExportRenderer>(
    mut render: Offline<'_, R>,
    progress: impl FnMut(u64, u64),
    mut process: impl FnMut(&mut R, &mut [[f32; 2]], &mut [[f32; 2]]) -> Result<(), RenderError>,
) -> Result<Audio, ExportError> {
    let sample_rate = render.options.sample_rate;
    let len = usize::try_from(render.len())
        .map_err(|_| ExportError::Invalid("capture exceeds the addressable frame count"))?;
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(len)
        .map_err(RenderError::OutputAllocation)?;
    let mut scratch = vec![[0.0; 2]; render.options.block_size];
    render.render_blocks(progress, |renderer, output| {
        let tap = &mut scratch[..output.len()];
        process(renderer, output, tap)?;
        frames.extend_from_slice(tap);
        Ok(())
    })?;
    Ok(Audio {
        sample_rate,
        frames,
    })
}

/// A fresh offline graph with a pre-fader tap that ignores the track's mute/solo suppression.
pub trait FreezeRenderer: ExportRenderer {
    fn seek_capture(&mut self, _start: u64) -> Result<(), RenderError> {
        Err(RenderError::Unsupported {
            location: "Track capture".into(),
            feature: "seeking to a bounce selection".into(),
        })
    }

    /// Returns the latency of the captured track.
    fn prepare_freeze(&mut self, track: usize) -> Result<usize, RenderError>;

    /// The part of that latency that no plug-in reports.
    fn pipeline_frames(&self, _track: usize) -> usize {
        0
    }

    fn freeze_block(
        &mut self,
        output: &mut [[f32; 2]],
        track: usize,
        tap: &mut [[f32; 2]],
    ) -> Result<(), RenderError>;
}

impl FreezeRenderer for Renderer {
    fn seek_capture(&mut self, start: u64) -> Result<(), RenderError> {
        self.seek(start);
        Ok(())
    }

    fn prepare_freeze(&mut self, track: usize) -> Result<usize, RenderError> {
        self.prepare_track_capture(track)?;
        self.track_tap_latency(track)
            .ok_or_else(|| RenderError::InvalidSetting("invalid capture track".into()))
    }

    fn freeze_block(
        &mut self,
        output: &mut [[f32; 2]],
        track: usize,
        tap: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        self.process_offline_freeze_tap(output, track, tap)
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl FreezeRenderer for ndms_engine::HostedOfflineRenderer {
    fn seek_capture(&mut self, start: u64) -> Result<(), RenderError> {
        self.seek(start)
    }

    fn prepare_freeze(&mut self, track: usize) -> Result<usize, RenderError> {
        self.prepare_track_capture(track)
    }

    fn pipeline_frames(&self, track: usize) -> usize {
        self.track_tap_pipeline(track)
    }

    fn freeze_block(
        &mut self,
        output: &mut [[f32; 2]],
        track: usize,
        tap: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        self.process_freeze_tap(output, track, tap)
    }
}
