// SPDX-License-Identifier: AGPL-3.0-only
// Nota ClipEditor/ClipMaterial.cs and ClipOtherShape.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_transport::{TempoMap, TempoPoint};

// Unlooped clips can keep their original beat clock after a tempo edit.
// Their placement is in song beats, their markers and envelopes in source beats.
pub(crate) struct RetainedTime {
    pub(in crate::editor) clock: TempoMap,
    pub(in crate::editor) anchor: f64,
    start: f64,
}

impl RetainedTime {
    pub(crate) fn read(clip: &Value) -> Option<Self> {
        let timing = &clip["retainedTiming"];
        if timing.is_null() || !clip["loop"].is_null() {
            return None;
        }
        let rows = timing["tempoPoints"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let (clock, anchor) = if rows.is_empty() {
            (TempoMap::constant(timing["flatBpm"].as_f64()?).ok()?, 0.)
        } else {
            if rows.len() > 2 * TempoMap::MAX_POINTS {
                return None;
            }
            let points = rows
                .iter()
                .map(|row| TempoPoint {
                    beat: number(&row["beat"], 0.),
                    bpm: f64::from(number(&row["value"], 0.) as f32),
                    curve: f64::from(number(&row["curve"], 0.) as f32),
                })
                .collect::<Vec<_>>();
            (
                TempoMap::from_points(&points).ok()?,
                number(&timing["originalStartBeat"], 0.),
            )
        };
        Some(Self {
            clock,
            anchor,
            start: timing["startSeconds"].as_f64()?,
        })
    }

    pub(crate) fn local(&self, project: &TempoMap, beat: f64) -> f64 {
        let seconds = self.clock.seconds_at(self.anchor) + (project.seconds_at(beat) - self.start);
        self.clock.beat_at_seconds(seconds) - self.anchor
    }

    pub(crate) fn elapsed(&self, local: f64) -> f64 {
        self.clock.seconds_at(self.anchor + local) - self.clock.seconds_at(self.anchor)
    }

    pub(crate) fn song(&self, project: &TempoMap, local: f64) -> f64 {
        project.beat_at_seconds(self.start + self.elapsed(local))
    }
}

// The waveform and envelope cover the material once. The playhead wraps through
// it, while ADSR follows the whole placement, including any saved split offset.
#[derive(Clone, Copy)]
pub(in crate::editor) struct Material<'a> {
    retained: Option<(&'a RetainedTime, &'a TempoMap)>,
    pub origin: f64,
    pub length: f64,
    pub shape_length: f64,
    region: Option<ClipLoop>,
    start: f64,
    duration: f64,
    shape_offset: f64,
}

impl<'a> Material<'a> {
    pub(in crate::editor) fn new(
        target: SelectedClip<'a>,
        length: f64,
        retained: Option<&'a RetainedTime>,
    ) -> Self {
        let region = ClipLoop::audio(target.data);
        let start = target.clip.start;
        let duration = region.and_then(|r| r.duration).unwrap_or(length);
        let timing = &target.data["loopTiming"];
        let mut material = Self {
            retained: retained.map(|clock| (clock, &target.song.tempo)),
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

    /// A MIDI clip's envelopes cover the whole clip in its own beats.
    pub(in crate::editor) fn midi(target: SelectedClip<'_>) -> Self {
        let start = target.clip.start;
        let length = target.clip.end - start;
        Self {
            retained: None,
            origin: start,
            length,
            shape_length: length,
            region: None,
            start,
            duration: length,
            shape_offset: 0.,
        }
    }

    fn phase(self, local: f64) -> f64 {
        self.region.map_or(local, |r| {
            r.begin + (local + r.offset).rem_euclid(r.end - r.begin)
        })
    }

    pub(in crate::editor) fn song_beat(self, local: f64) -> f64 {
        self.retained
            .map_or(self.origin + local, |(time, tempo)| time.song(tempo, local))
    }

    // The point panel expresses a duration in song beats per material beat.
    pub(super) fn song_scale(self) -> f64 {
        if self.retained.is_some() && self.length > 0. {
            (self.song_beat(self.length) - self.origin) / self.length
        } else {
            1.
        }
    }

    pub(in crate::editor) fn local_beat(self, song: f64) -> f64 {
        self.retained
            .map_or(song - self.origin, |(time, tempo)| time.local(tempo, song))
    }

    pub(in crate::editor) fn position(self, song: f64) -> Option<f64> {
        let local = self
            .retained
            .map_or(song - self.start, |(time, tempo)| time.local(tempo, song));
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
        painter.add(egui::Shape::line(points, Stroke::new(1., color(SUBTLE))));
    }
}
