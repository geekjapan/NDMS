// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// SamplerSlicePanel.cs and SamplerSliceGrid.cs at ea4778c2.

use eframe::egui::{self, ComboBox, Ui};

use super::{
    Bounds, Sample, SamplerPlayback, SamplerProgram, choose, generate_cuts, integer, number,
};

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Transients,
    Beats,
    Regions,
    Manual,
}

#[derive(Clone)]
struct Settings {
    method: Method,
    regions: usize,
    division: usize,
    reslice_on_enable: bool,
    message: &'static str,
}

impl Settings {
    fn new(program: &SamplerProgram) -> Self {
        let manual = program.sliced
            && !program.cuts().is_empty()
            && program.cuts().iter().all(|&cut| cut > 0);
        Self {
            method: if manual {
                Method::Manual
            } else {
                Method::Transients
            },
            regions: 8,
            division: 16,
            reslice_on_enable: false,
            message: "",
        }
    }

    fn generate(&mut self, program: &mut SamplerProgram, sample: &Sample, bounds: Bounds) {
        let [a, b, _, _] = bounds.0;
        self.message = "";
        match self.method {
            Method::Manual => {}
            Method::Transients => generate_cuts(program, bounds, sample.transient_cuts(a, b)),
            Method::Beats if program.source_bpm == 0. => self.message = "Set source BPM first",
            Method::Beats | Method::Regions => {
                let beats = self.method == Method::Beats;
                let count = if beats { 64 } else { self.regions };
                let bpm = program.source_bpm;
                let cuts = (1..count)
                    .map(|i| {
                        let offset = if beats {
                            i as f64 * sample.rate() * (60. / bpm) * (4. / self.division as f64)
                        } else {
                            (i * (b - a)) as f64 / count as f64
                        };
                        a as i64 + offset.round_ties_even() as i64
                    })
                    .take_while(|&frame| frame < b as i64);
                generate_cuts(program, bounds, cuts);
            }
        }
    }

    fn method_controls(&mut self, ui: &mut Ui, program: &mut SamplerProgram) -> bool {
        let mut regenerate = false;
        ui.horizontal_wrapped(|ui| {
            for (method, label) in [
                (Method::Transients, "Transient cuts"),
                (Method::Beats, "Beat cuts"),
                (Method::Regions, "Equal regions"),
                (Method::Manual, "Manual"),
            ] {
                if ui.selectable_label(self.method == method, label)
                    .on_hover_text(if method == Method::Manual {
                        "Keep all cuts when the playable range changes."
                    } else {
                        "Replace generated cuts and keep manual cuts. Undo restores the previous cuts."
                    }).clicked() {
                    self.method = method;
                    regenerate = true;
                }
            }
        });
        match self.method {
            Method::Regions => regenerate |= integer(ui, "Regions", &mut self.regions, 2..=64),
            Method::Beats => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Beat division");
                    let old = self.division;
                    ComboBox::from_id_salt("beat-division")
                        .width(66.)
                        .selected_text(format!("1/{old}"))
                        .show_ui(ui, |ui| {
                            for value in [1, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64] {
                                ui.selectable_value(
                                    &mut self.division,
                                    value,
                                    format!("1/{value}"),
                                );
                            }
                        });
                    regenerate |= old != self.division;
                });
            }
            _ => {}
        }
        if ui.button("Clear cuts").clicked() {
            program.set_cuts(Vec::new());
            self.message = "";
        }
        regenerate
    }
}

pub(super) fn show(
    ui: &mut Ui,
    sample: &Sample,
    program: &mut SamplerProgram,
    bounds: Bounds,
    range_changed: bool,
) {
    let id = ui.id().with("slice-tools");
    let mut settings = ui
        .data(|data| data.get_temp::<Settings>(id))
        .unwrap_or_else(|| Settings::new(program));
    let mut playback = program.playback as usize;
    if choose(
        ui,
        "Playback",
        &mut playback,
        &["Repitch", "Stretch", "Sync"],
    ) {
        if playback == 2 && program.source_bpm == 0. {
            settings.message = "Set source BPM first";
        } else {
            settings.message = "";
            program.playback = [
                SamplerPlayback::Repitch,
                SamplerPlayback::Stretch,
                SamplerPlayback::Sync,
            ][playback];
        }
    }
    let old_bpm = program.source_bpm;
    if old_bpm == 0. {
        if ui
            .button("Set 120 BPM")
            .on_hover_text("Source BPM is unknown. Set a starting tempo to edit.")
            .clicked()
        {
            program.source_bpm = 120.;
        }
    } else {
        number(
            ui,
            "Source BPM",
            &mut program.source_bpm,
            20.0..=400.0,
            " BPM",
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(old_bpm >= 40., egui::Button::new("÷2"))
                .clicked()
            {
                program.source_bpm = old_bpm * 0.5;
            }
            if ui
                .add_enabled(old_bpm <= 200., egui::Button::new("×2"))
                .clicked()
            {
                program.source_bpm = old_bpm * 2.;
            }
        });
    }
    let bpm_changed = old_bpm != program.source_bpm;
    if bpm_changed {
        settings.message = "";
    }
    let toggled = ui.checkbox(&mut program.sliced, "Slice").changed();
    if program.sliced {
        let enabled = toggled && (program.cuts().is_empty() || settings.reslice_on_enable);
        settings.reslice_on_enable = false;
        let selected = settings.method_controls(ui, program);
        if selected || enabled || range_changed || bpm_changed && settings.method == Method::Beats {
            settings.generate(program, sample, bounds);
        }
    } else if range_changed {
        settings.reslice_on_enable = true;
    }
    if !settings.message.is_empty() {
        ui.small(settings.message);
    }
    ui.data_mut(|data| data.insert_temp(id, settings));
}
