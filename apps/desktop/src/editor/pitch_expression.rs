// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use eframe::egui::{Slider, Ui};
use ndms_session::{Command, NoteId};

use super::SelectedClip;

pub(super) mod lilt;

pub(super) struct Controls {
    depth: f64,
    rate: f64,
    phase: f64,
    delay: f64,
    fade: f64,
    pub(super) lilt: lilt::Lilt,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            depth: 25.0,
            rate: 5.5,
            phase: 0.0,
            delay: 50.0,
            fade: 50.0,
            lilt: lilt::Lilt::default(),
        }
    }
}

impl Controls {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        notes: &BTreeSet<NoteId>,
        out: &mut Vec<Command>,
    ) {
        let ids = target.session.note_ids(target.id).unwrap_or_default();
        let active_notes: Vec<_> = notes
            .iter()
            .copied()
            .filter(|note| ids.binary_search(note).is_ok())
            .collect();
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
                        clip: target.id,
                        notes: active_notes.clone(),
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
            ui.separator();
            let (mut active, mut bypassed) = (false, false);
            for &note in &active_notes {
                match target.session.note_lilt_bypassed(note) {
                    Some(false) => active = true,
                    Some(true) => bypassed = true,
                    None => {}
                }
                if active && bypassed {
                    break;
                }
            }
            if self.lilt.show(ui, target, notes, active || bypassed) {
                ui.close();
            }
            for (label, enabled, bypassed) in [
                ("Bypass LILT", active, true),
                ("Restore LILT", bypassed, false),
            ] {
                if ui
                    .add_enabled(enabled, eframe::egui::Button::new(label))
                    .clicked()
                {
                    out.push(Command::SetNoteLiltBypass {
                        clip: target.id,
                        notes: active_notes.clone(),
                        bypassed,
                    });
                    ui.close();
                }
            }
            if ui
                .add_enabled(active || bypassed, eframe::egui::Button::new("Remove LILT"))
                .clicked()
            {
                out.push(Command::RemoveNoteLilt {
                    clip: target.id,
                    notes: active_notes.clone(),
                });
                ui.close();
            }
        });
    }
}
