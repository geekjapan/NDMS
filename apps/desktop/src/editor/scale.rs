// SPDX-License-Identifier: AGPL-3.0-only
// Scale choices follow Nota ea4778c2 MidiScales.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Popup, PopupCloseBehavior, Ui};
use ndms_midi_effects::SCALE_MASKS;

use super::NOTES;

pub(super) const MODES: [&str; 10] = [
    "Major",
    "Natural Minor",
    "Harmonic Minor",
    "Dorian",
    "Phrygian",
    "Lydian",
    "Mixolydian",
    "Pentatonic Major",
    "Pentatonic Minor",
    "Chromatic",
];

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Scale {
    pub(super) enabled: bool,
    pub(super) root: usize,
    mode: usize,
}

impl Scale {
    pub(super) fn controls(&mut self, ui: &mut Ui) {
        ui.toggle_value(
            &mut self.enabled,
            format!("{} {}", NOTES[self.root], MODES[self.mode].to_lowercase()),
        )
        .on_hover_text(loc("Highlight pitches in the selected scale"));
        let button = ui.button(loc("Set Scale"));
        Popup::menu(&button)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .width(260.0)
            .show(|ui| {
                ui.label(loc("Key"));
                ui.horizontal_wrapped(|ui| {
                    for (root, key) in NOTES.into_iter().enumerate() {
                        self.enabled |= ui.selectable_value(&mut self.root, root, key).clicked();
                    }
                });
                ui.label(loc("Mode"));
                ui.horizontal_wrapped(|ui| {
                    for (mode, name) in MODES.into_iter().enumerate() {
                        self.enabled |= ui.selectable_value(&mut self.mode, mode, name).clicked();
                    }
                });
            });
    }

    pub(super) fn hatch(self, painter: &egui::Painter, rect: egui::Rect, pitch: i32) {
        if self.contains(pitch) {
            return;
        }
        let bounds = rect.intersect(painter.clip_rect());
        if !bounds.is_positive() {
            return;
        }
        let painter = painter.with_clip_rect(bounds);
        // PianoRollView.cs:417
        let shade = super::role("BgSunken").gamma_multiply_u8(0x8C);
        let mut x = bounds.left() - bounds.height();
        while x < bounds.right() {
            painter.line_segment(
                [
                    egui::pos2(x, bounds.bottom()),
                    egui::pos2(x + bounds.height(), bounds.top()),
                ],
                egui::Stroke::new(1., shade),
            );
            x += 6.;
        }
    }

    pub(super) fn mask(self) -> u16 {
        if self.enabled {
            SCALE_MASKS[self.mode]
        } else {
            0xfff
        }
    }

    pub(super) fn contains(self, pitch: i32) -> bool {
        let relative = (pitch - self.root as i32).rem_euclid(12);
        self.mask() & (1 << relative) != 0
    }
}
