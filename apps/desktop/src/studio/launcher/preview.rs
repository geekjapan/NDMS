// SPDX-License-Identifier: AGPL-3.0-only
// Clip miniatures follow Nota SessionView.Grid.cs and SessionView.Inspector.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::cell::OnceCell;

use eframe::egui::{Color32, Mesh, Painter, Pos2, Rect, Stroke, pos2, vec2};
use serde_json::Value;

use crate::editor::warp::SlotSource;
use crate::song::{Assets, Waveform, array};
use crate::theme::{self, GREEN};

/// The two places a clip is drawn, with the sizes the original uses in each.
#[derive(Clone, Copy)]
pub(super) struct Look {
    place: usize,
    buckets: usize,
    note: f32,
    narrowest: f32,
    playhead: f32,
}

pub(super) const CELL: Look = Look {
    place: 0,
    buckets: 44,
    note: 3.,
    narrowest: 1.5,
    playhead: 2.,
};
pub(super) const INSPECTOR: Look = Look {
    place: 1,
    buckets: 96,
    note: 5.,
    narrowest: 2.,
    playhead: 4.,
};

/// Below this a miniature cannot be read, and the cell keeps the name and length alone.
const LEAST_HEIGHT: f32 = 8.;

/// A clip's drawn content. It belongs to one project revision, like the grid that holds it.
pub(super) enum Preview {
    Notes(Vec<NoteBar>),
    Audio {
        sample: String,
        length: f64,
        levels: [OnceCell<Vec<f32>>; 2],
    },
}

/// A note as fractions of the clip: its left and right edges, and its height below the top note.
pub(super) struct NoteBar {
    left: f32,
    right: f32,
    drop: f32,
}

impl Preview {
    pub(super) fn read(slot: &Value, length: f64) -> Self {
        if let Some(sample) = slot["audio"]["sample"].as_str() {
            return Self::Audio {
                sample: sample.to_owned(),
                length,
                levels: Default::default(),
            };
        }
        let notes: Vec<_> = array(&slot["notes"])
            .iter()
            .map(|note| {
                let start = note["start"].as_f64().unwrap_or(0.);
                let end = start + note["length"].as_f64().unwrap_or(0.).max(0.);
                (start, end, note["pitch"].as_f64().unwrap_or(60.) as f32)
            })
            .collect();
        let (low, high) = notes
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), note| {
                (low.min(note.2), high.max(note.2))
            });
        let range = (high - low).max(1.);
        Self::Notes(
            notes
                .into_iter()
                .filter(|&(start, ..)| start < length)
                .map(|(start, end, pitch)| NoteBar {
                    left: (start / length) as f32,
                    right: (end.min(length) / length) as f32,
                    drop: (high - pitch) / range,
                })
                .collect(),
        )
    }

    /// Audio needs `slot` once, when its waveform has loaded.
    pub(super) fn paint<'s>(
        &self,
        painter: &Painter,
        area: Rect,
        ink: Color32,
        look: Look,
        assets: Option<&Assets>,
        slot: impl FnOnce() -> Option<&'s Value>,
    ) {
        if !area.is_positive() || area.height() < LEAST_HEIGHT {
            return;
        }
        let mut mesh = Mesh::default();
        match self {
            Self::Notes(notes) => {
                for note in notes {
                    let left = area.left() + note.left * area.width();
                    let width = ((note.right - note.left) * area.width()).max(look.narrowest);
                    let top = area.top() + note.drop * (area.height() - look.note);
                    mesh.add_colored_rect(
                        Rect::from_min_size(pos2(left, top), vec2(width, look.note)),
                        ink,
                    );
                }
            }
            Self::Audio {
                sample,
                length,
                levels,
            } => {
                let levels = &levels[look.place];
                if levels.get().is_none()
                    && let Some(Ok(wave)) = assets.and_then(|a| a.waveforms.get(sample))
                    && let Some(slot) = slot()
                {
                    let _ = levels.set(peaks(wave, slot, *length, look.buckets));
                }
                let Some(levels) = levels.get().filter(|levels| !levels.is_empty()) else {
                    return;
                };
                let step = area.width() / levels.len() as f32;
                let width = (step * 0.62).max(1.);
                for (index, level) in levels.iter().enumerate() {
                    let height = (level * area.height()).max(1.);
                    let left = area.left() + index as f32 * step;
                    let top = area.center().y - height / 2.;
                    mesh.add_colored_rect(
                        Rect::from_min_size(pos2(left, top), vec2(width, height)),
                        ink,
                    );
                }
            }
        }
        painter
            .with_clip_rect(area.intersect(painter.clip_rect()))
            .add(mesh);
    }
}

/// The clip's loudest level in each part of its length, scaled so the loudest part is 1.
fn peaks(wave: &Waveform, slot: &Value, length: f64, buckets: usize) -> Vec<f32> {
    let Some(source) = SlotSource::read(slot, length, wave.frames) else {
        return Vec::new();
    };
    let edge = |bucket: usize| source.at(bucket as f64 / buckets as f64);
    let mut levels: Vec<_> = (0..buckets)
        .map(|bucket| {
            let (a, b) = (edge(bucket), edge(bucket + 1));
            let start = a.min(b).floor() as usize;
            let end = (a.max(b).ceil() as usize).max(start + 1);
            let [low, high] = wave.peaks(start, end);
            high.max(-low)
        })
        .collect();
    let loudest = levels.iter().copied().fold(1e-6, f32::max);
    levels.iter_mut().for_each(|level| *level /= loudest);
    levels
}

/// Where the clip is, drawn over its miniature.
pub(super) fn playhead(painter: &Painter, area: Rect, look: Look, played: f32) {
    let x = (area.left() + played.clamp(0., 1.) * area.width()).round() + 0.5;
    painter.vline(
        x,
        area.top() - look.playhead..=area.bottom() + look.playhead,
        Stroke::new(1., theme::color(theme::INK)),
    );
}

/// The part of the clip already played, in place of its launch triangle.
pub(super) fn pie(painter: &Painter, center: Pos2, played: f32) {
    const RADIUS: f32 = 5.5;
    let ink = theme::color(GREEN);
    painter.circle_filled(center, RADIUS, ink.gamma_multiply(0.2));
    let played = played.clamp(0., 1.);
    if played <= 0.001 {
        return;
    }
    if played >= 0.999 {
        painter.circle_filled(center, RADIUS, ink);
        return;
    }
    let steps = (played * 32.).ceil() as u32;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, ink);
    for step in 0..=steps {
        let angle = played * std::f32::consts::TAU * step as f32 / steps as f32;
        mesh.colored_vertex(center + RADIUS * vec2(angle.sin(), -angle.cos()), ink);
        if step > 0 {
            mesh.add_triangle(0, step, step + 1);
        }
    }
    painter.add(mesh);
}
