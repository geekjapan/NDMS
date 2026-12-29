// SPDX-License-Identifier: AGPL-3.0-only
// Detected warps follow Nota AudioClipEditorView.cs and ClipWarpOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    ops::Range,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use eframe::egui::Context;
use ndms_import::TempoDetector;
use ndms_session::{ClipId, ClipWarp, ClipWarpMode, Command, WarpMarker};
use serde_json::Value;

use super::{SelectedClip, Timing};
use crate::song::{ClipContent, Waveform};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Goal {
    /// The first Warp of a clip: at its own tempo, or at its present length without one.
    Enable,
    Tempo,
    Transients,
}

/// Finds a clip's tempo and hits off the UI thread.
#[derive(Default)]
pub(in crate::editor) struct Detector {
    job: Option<Job>,
    pub(super) found: Option<(ClipId, f64)>,
}

struct Job {
    clip: ClipId,
    data: Value,
    goal: Goal,
    result: mpsc::Receiver<(f64, Vec<usize>)>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Detector {
    pub(super) fn running(&self) -> Option<Goal> {
        self.job.as_ref().map(|job| job.goal)
    }

    pub(super) fn start(
        &mut self,
        ctx: &Context,
        target: SelectedClip<'_>,
        wave: &Waveform,
        source: Range<f64>,
        goal: Goal,
    ) {
        let ClipContent::Audio { reference, .. } = &target.clip.content else {
            return;
        };
        let Some(document) = target.session.document_identity().upgrade() else {
            return;
        };
        let reference = reference.clone();
        let (frames, rate) = (wave.frames, wave.sample_rate);
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.job = Some(Job {
            clip: target.id,
            data: target.data.clone(),
            goal,
            result,
            cancelled: Arc::clone(&cancelled),
        });
        let ctx = ctx.clone();
        // Without a thread the channel closes, which reads as "nothing found".
        let _ = std::thread::Builder::new()
            .name("warp-detection".into())
            .spawn(move || {
                let range = source.start as usize..source.end as usize;
                let found = document
                    .resolve_sample(&reference)
                    .ok()
                    .and_then(|path| detect(&path, frames, rate, range, goal, &cancelled));
                if tx.send(found.unwrap_or_default()).is_ok() {
                    ctx.request_repaint();
                }
            });
    }

    /// Warps the clip once its detection ends. A clip that changed meanwhile keeps its edit.
    pub(in crate::editor) fn poll(
        &mut self,
        target: SelectedClip<'_>,
        source: Option<Range<f64>>,
        rate: u32,
        material_beats: f64,
        out: &mut Vec<Command>,
    ) {
        self.found = self.found.filter(|(clip, _)| *clip == target.id);
        let stale = |job: &mut Job| job.clip != target.id || job.data != *target.data;
        self.job.take_if(stale);
        let Some(job) = &self.job else { return };
        let (bpm, onsets) = match job.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            found => found.unwrap_or_default(),
        };
        let goal = job.goal;
        self.job = None;
        let Some(source) = source else { return };
        if goal != Goal::Enable {
            self.found = Some((target.id, bpm));
        }
        let neutral = Timing::read(target, source.clone(), false, material_beats);
        let Some(timing) = Timing::seeded(source, rate, bpm, &onsets)
            .or_else(|| neutral.filter(|_| goal == Goal::Enable))
        else {
            return;
        };
        if goal == Goal::Transients
            && ClipWarpMode::from_clip(target.data).ok() != Some(ClipWarpMode::Beats)
        {
            out.push(Command::SetAudioClipWarpMode {
                clip: target.id,
                mode: ClipWarpMode::Beats,
            });
        }
        out.push(timing.command(target.id));
    }
}

impl Timing {
    /// A fresh warp at `bpm` that plays the whole source.
    pub(super) fn seeded(
        source: Range<f64>,
        rate: u32,
        bpm: f64,
        onsets: &[usize],
    ) -> Option<Self> {
        let length = source.end - source.start;
        let (beats, markers) = ndms_import::beat_markers(source.start, length, rate, bpm, onsets)?;
        let markers = markers
            .into_iter()
            .map(|(source_frame, beat)| WarpMarker { beat, source_frame })
            .collect();
        Some(Self {
            warp: ClipWarp { beats, markers },
            play_window: [0.0; 2],
        })
    }
}

fn detect(
    path: &Path,
    frames: usize,
    rate: u32,
    range: Range<usize>,
    goal: Goal,
    cancelled: &AtomicBool,
) -> Option<(f64, Vec<usize>)> {
    let mut reader = ndms_media::WavReader::open(std::fs::File::open(path).ok()?).ok()?;
    if reader.len() != frames || reader.sample_rate() != rate {
        return None;
    }
    let mut detector = TempoDetector::new(rate);
    let mut block = [[0.0; 2]; 8192];
    for start in range.clone().step_by(block.len()) {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let part = &mut block[..(range.end - start).min(8192)];
        if reader.read_frames(start, part).ok()? != part.len() {
            return None;
        }
        detector.push(part);
    }
    Some(detector.finish(goal == Goal::Transients))
}

#[cfg(test)]
#[path = "detect_tests.rs"]
mod tests;
