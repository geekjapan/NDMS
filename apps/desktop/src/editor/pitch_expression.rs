// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{Slider, Ui};
use ndms_session::{Command, NoteId};

use super::{ClipSet, clip_set::RollNote};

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

fn selected<'a>(clips: &ClipSet<'a>, notes: &BTreeSet<NoteId>) -> Vec<RollNote<'a>> {
    ClipSet::unique_notes(notes.iter().filter_map(|&id| clips.note(id))).collect()
}

impl Controls {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        notes: &BTreeSet<NoteId>,
        out: &mut Vec<Command>,
    ) {
        ui.menu_button("Pitch expression", |ui| {
            let target = clips.active.target;
            let mut groups = BTreeMap::new();
            for note in selected(clips, notes) {
                groups
                    .entry(note.clip.target.id)
                    .or_insert_with(Vec::new)
                    .push(note.id);
            }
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
                    out.extend(
                        groups
                            .iter()
                            .map(|(&clip, notes)| Command::GenerateNoteVibrato {
                                clip,
                                notes: notes.clone(),
                                depth_cents: self.depth,
                                rate_hz: self.rate,
                                phase: self.phase,
                                delay_ms: self.delay,
                                fade_ms: self.fade,
                                replace_bend,
                            }),
                    );
                    ui.close();
                }
            }
            ui.separator();
            let (mut active, mut bypassed) = (false, false);
            for &note in groups.values().flatten() {
                match target.session.note_lilt_bypassed(note) {
                    Some(false) => active = true,
                    Some(true) => bypassed = true,
                    None => {}
                }
                if active && bypassed {
                    break;
                }
            }
            if self.lilt.show(ui, clips, notes, active || bypassed) {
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
                    out.extend(
                        groups
                            .iter()
                            .map(|(&clip, notes)| Command::SetNoteLiltBypass {
                                clip,
                                notes: notes.clone(),
                                bypassed,
                            }),
                    );
                    ui.close();
                }
            }
            if ui
                .add_enabled(active || bypassed, eframe::egui::Button::new("Remove LILT"))
                .clicked()
            {
                out.extend(groups.iter().map(|(&clip, notes)| Command::RemoveNoteLilt {
                    clip,
                    notes: notes.clone(),
                }));
                ui.close();
            }
        });
    }
}
