// SPDX-License-Identifier: AGPL-3.0-only
// Visible sample detail follows Nota AudioClipEditorView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::song::Waveform;
use std::{
    ops::Range,
    sync::{Arc, Weak, mpsc},
};

#[derive(Default)]
pub(crate) struct Detail {
    source: Weak<Waveform>,
    slice: Option<Slice>,
    pending: Option<mpsc::Receiver<Option<Slice>>>,
    failed: bool,
}

struct Slice {
    start: usize,
    wave: Waveform,
}

impl Detail {
    pub(in crate::editor) fn visible<'a>(
        &'a mut self,
        target: SelectedClip<'_>,
        overview: &'a Arc<Waveform>,
        painter: &egui::Painter,
        area: Rect,
        source: impl Fn(f32) -> f64,
    ) -> (&'a Waveform, f64) {
        let ClipContent::Audio { reference, .. } = &target.clip.content else {
            return (overview, 0.);
        };
        self.visible_source(target.session, reference, overview, painter, area, source)
    }

    pub(crate) fn visible_source<'a>(
        &'a mut self,
        session: &ProjectSession,
        reference: &str,
        overview: &'a Arc<Waveform>,
        painter: &egui::Painter,
        area: Rect,
        source: impl Fn(f32) -> f64,
    ) -> (&'a Waveform, f64) {
        let area = area.intersect(painter.clip_rect());
        if !area.is_positive() {
            return (overview, 0.);
        }
        if !std::ptr::eq(self.source.as_ptr(), Arc::as_ptr(overview)) {
            *self = Self {
                source: Arc::downgrade(overview),
                ..Self::default()
            };
        }
        let fallback = (overview.as_ref(), 0.);
        let a = source(area.left());
        let b = source(area.right());
        let from = (a.min(b).floor() as usize).saturating_sub(1);
        let to = (a.max(b).ceil() as usize)
            .saturating_add(1)
            .min(overview.frames);
        let span = to.saturating_sub(from);
        let pixels = f64::from(area.width() * painter.ctx().pixels_per_point());
        let resolution = |frames: usize| frames.div_ceil(8192) as f64 * pixels / span as f64;
        // Bound the worker's PCM buffer even for a multi-hour streamed source.
        const MAX_FRAMES: usize = 1 << 20;
        if span == 0
            || span > MAX_FRAMES
            || overview.frames <= 8192
            || resolution(overview.frames) <= 1.5
            || self.failed
        {
            return fallback;
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Some(slice)) => self.slice = Some(slice),
                Err(mpsc::TryRecvError::Empty) => return fallback,
                _ => {
                    self.failed = true;
                    self.pending = None;
                    return fallback;
                }
            }
            self.pending = None;
        }
        if let Some(slice) = &self.slice
            && slice.start <= from
            && to <= slice.start + slice.wave.frames
            && (slice.wave.frames <= 8192
                || resolution(slice.wave.frames) <= 1.5
                || slice.wave.frames.div_ceil(8192) <= span.div_ceil(8192))
        {
            return (&slice.wave, slice.start as f64);
        }
        let Some(document) = session.document_identity().upgrade() else {
            return fallback;
        };
        let padding = if span <= MAX_FRAMES / 3 && (resolution(span * 3) <= 1.5 || span <= 8192 / 3)
        {
            span
        } else {
            0
        };
        let range = from.saturating_sub(padding)..to.saturating_add(padding).min(overview.frames);
        let reference = reference.to_owned();
        let (frames, rate) = (overview.frames, overview.sample_rate);
        let (tx, rx) = mpsc::channel();
        let ctx = painter.ctx().clone();
        self.pending = Some(rx);
        let _ = std::thread::Builder::new()
            .name("waveform-detail".into())
            .spawn(move || {
                let detail = document
                    .resolve_sample(&reference)
                    .ok()
                    .and_then(|path| read_slice(&path, frames, rate, range));
                if tx.send(detail).is_ok() {
                    ctx.request_repaint();
                }
            });
        fallback
    }
}

fn read_slice(
    path: &std::path::Path,
    frames: usize,
    rate: u32,
    range: Range<usize>,
) -> Option<Slice> {
    let mut reader = ndms_media::WavReader::open(std::fs::File::open(path).ok()?).ok()?;
    if reader.len() != frames || reader.sample_rate() != rate {
        return None;
    }
    let mut data = vec![[0.; 2]; range.len()];
    if reader.read_frames(range.start, &mut data).ok()? != data.len() {
        return None;
    }
    Some(Slice {
        start: range.start,
        wave: Waveform::from_frames(rate, &data),
    })
}
