// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use eframe::egui::{Slider, Ui};
use ndms_session::{ClipId, Command, NoteId};

pub(super) struct Controls {
    depth: f64,
    rate: f64,
    phase: f64,
    delay: f64,
    fade: f64,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            depth: 25.0,
            rate: 5.5,
            phase: 0.0,
            delay: 50.0,
            fade: 50.0,
        }
    }
}

impl Controls {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        clip: ClipId,
        notes: &BTreeSet<NoteId>,
        out: &mut Vec<Command>,
    ) {
        ui.menu_button("Pitch expression", |ui| {
            ui.add(Slider::new(&mut self.depth, 0.0..=100.0).text("Depth (cents)"));
            ui.add(Slider::new(&mut self.rate, 4.0..=8.0).text("Rate (Hz)"));
            ui.add(Slider::new(&mut self.phase, -1.0..=1.0).text("Phase (rad)"));
            ui.add(Slider::new(&mut self.delay, 0.0..=1000.0).text("Delay (ms)"));
            ui.add(Slider::new(&mut self.fade, 10.0..=1000.0).text("Fade (ms)"));
            for (label, replace_bend) in [
                ("Generate vibrato", false),
                ("Replace bend with vibrato", true),
            ] {
                if ui.button(label).clicked() {
                    out.push(Command::GenerateNoteVibrato {
                        clip,
                        notes: notes.iter().copied().collect(),
                        depth_cents: self.depth,
                        rate_hz: self.rate,
                        phase: self.phase,
                        delay_ms: self.delay,
                        fade_ms: self.fade,
                        replace_bend,
                    });
                    ui.close();
                }
            }
        });
    }
}
