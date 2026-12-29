// SPDX-License-Identifier: AGPL-3.0-only
// Nota ClipEditor/ClipMaterial.cs and ClipOtherShape.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

// The waveform and envelope cover the material once. The playhead wraps through
// it, while ADSR follows the whole placement, including any saved split offset.
#[derive(Clone, Copy)]
pub(in crate::editor) struct Material {
    pub origin: f64,
    pub length: f64,
    pub shape_length: f64,
    region: Option<ClipLoop>,
    start: f64,
    duration: f64,
    shape_offset: f64,
}

impl Material {
    pub(in crate::editor) fn new(target: SelectedClip<'_>, length: f64) -> Self {
        let region = ClipLoop::audio(target.data);
        let start = target.clip.start;
        let duration = region.and_then(|r| r.duration).unwrap_or(length);
        let timing = &target.data["loopTiming"];
        let mut material = Self {
            start,
            duration,
            origin: start,
            length,
            region,
            shape_length: number(&timing["duration"], duration),
            shape_offset: number(&timing["offset"], 0.),
        };
        material.origin -= material.phase(0.);
        material
    }

    fn phase(self, local: f64) -> f64 {
        self.region.map_or(local, |r| {
            r.begin + (local + r.offset).rem_euclid(r.end - r.begin)
        })
    }

    pub(in crate::editor) fn position(self, song: f64) -> Option<f64> {
        let local = song - self.start;
        (0. ..=self.duration)
            .contains(&local)
            .then(|| self.phase(local))
            .filter(|beat| (0. ..=self.length).contains(beat))
    }

    pub(in crate::editor) fn gain(self, shape: ClipAdsr, beat: f64, editing: bool) -> f32 {
        let Some(region) = self.region else {
            return audio_view::gain_at(shape, beat, self.length);
        };
        let at = if editing {
            beat / self.length * self.shape_length
        } else {
            let local = beat - self.phase(0.);
            self.shape_offset
                + if local < 0. {
                    (local + region.end - region.begin).max(0.)
                } else {
                    local
                }
        };
        audio_view::gain_at(shape, at, self.shape_length)
    }

    pub(in crate::editor) fn paint_adsr(
        self,
        painter: &egui::Painter,
        frame: audio_view::AdsrFrame,
        edit: &audio_view::AdsrInteraction,
        handles: bool,
        bpm: f64,
    ) {
        if self.region.is_none() || handles {
            return frame.paint(painter, edit, handles, color(SUBTLE), bpm);
        }
        let visible = frame.rect.intersect(painter.clip_rect());
        if !visible.is_positive() || edit.preview == ClipAdsr::default() {
            return;
        }
        let count = visible.width().ceil().clamp(1., 4000.) as usize;
        let points = (0..=count)
            .map(|index| {
                let x = egui::lerp(visible.x_range(), index as f32 / count as f32);
                let beat = f64::from((x - frame.rect.left()) / frame.rect.width()) * self.length;
                pos2(
                    x,
                    frame.rect.bottom()
                        - frame.rect.height() * self.gain(edit.preview, beat, false),
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(1., SUBTLE)));
    }
}
