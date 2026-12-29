// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// SamplerSlicePanel.cs and SamplerSliceGrid.cs at ea4778c2.

use std::sync::{Arc, mpsc};

use eframe::egui::{self, ComboBox, Ui};
use ndms_session::Stamp;

use super::{
    Bounds, Sample, SamplerPlayback, SamplerProgram, choose, generate_cuts, integer, number, source,
};

enum Request {
    Cuts(u8),
    Tempo,
}

enum Analysis {
    Cuts(Bounds, Vec<i64>),
    Tempo(Option<f64>),
}

pub(super) struct Pending {
    stamp: Stamp,
    owner: egui::Id,
    result: mpsc::Receiver<Analysis>,
}

impl Pending {
    pub(super) fn matches(&self, ui: &Ui, stamp: Stamp) -> bool {
        self.stamp == stamp && self.owner == ui.id()
    }

    fn start(
        ui: &Ui,
        stamp: Stamp,
        sample: &Sample,
        bounds: Bounds,
        request: Request,
    ) -> std::io::Result<Self> {
        let (send, result) = mpsc::channel();
        let ctx = ui.ctx().clone();
        let audio = Arc::clone(&sample.audio);
        std::thread::Builder::new()
            .name("sampler-analysis".into())
            .spawn(move || {
                let [a, b, _, _] = bounds.0;
                let value = match request {
                    Request::Cuts(sensitivity) => {
                        Analysis::Cuts(bounds, source::transients(&audio, a, b, sensitivity))
                    }
                    Request::Tempo => {
                        let attacks = source::transients(&audio, a, b, 55);
                        Analysis::Tempo(source::tempo(&attacks, audio.sample_rate.into()))
                    }
                };
                if send.send(value).is_ok() {
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            stamp,
            owner: ui.id(),
            result,
        })
    }
}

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
    sensitivity: u8,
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
            sensitivity: 55,
            reslice_on_enable: false,
            message: "",
        }
    }

    fn generate(
        &mut self,
        program: &mut SamplerProgram,
        sample: &Sample,
        bounds: Bounds,
    ) -> Option<Request> {
        let [a, b, _, _] = bounds.0;
        self.message = "";
        match self.method {
            Method::Manual => {}
            Method::Transients => return Some(Request::Cuts(self.sensitivity)),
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
        None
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
            Method::Transients => {
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label("Sensitivity");
                    let value = ui
                        .add(
                            egui::DragValue::new(&mut self.sensitivity)
                                .speed(0.5)
                                .range(1..=100)
                                .suffix("%"),
                        )
                        .labelled_by(label.id);
                    regenerate |= value.drag_stopped() || value.changed() && !value.dragged();
                });
            }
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
    stamp: Stamp,
    sample: &mut Sample,
    program: &mut SamplerProgram,
    original: Bounds,
    mut bounds: Bounds,
) -> Bounds {
    let range_changed = bounds.0[..2] != original.0[..2];
    let id = ui.id().with("slice-tools");
    let mut settings = ui
        .data(|data| data.get_temp::<Settings>(id))
        .unwrap_or_else(|| Settings::new(program));
    let old_bpm = program.source_bpm;
    if let Some(job) = sample.pending.take() {
        match job.result.try_recv() {
            Ok(Analysis::Cuts(window, cuts)) => {
                program.sliced = true;
                bounds = window;
                generate_cuts(program, bounds, cuts);
            }
            Ok(Analysis::Tempo(Some(bpm))) => program.source_bpm = bpm,
            Ok(Analysis::Tempo(None)) => settings.message = "Tempo not found",
            Err(mpsc::TryRecvError::Empty) => sample.pending = Some(job),
            Err(mpsc::TryRecvError::Disconnected) => settings.message = "Analysis stopped",
        }
        if sample.pending.is_none() {
            ui.ctx().request_repaint();
        }
    }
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
    let mut request = ui.button("Detect BPM").clicked().then_some(Request::Tempo);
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
    let was_sliced = program.sliced;
    let toggled = ui.checkbox(&mut program.sliced, "Slice").changed();
    if program.sliced {
        let enabled = toggled && (program.cuts().is_empty() || settings.reslice_on_enable);
        settings.reslice_on_enable = false;
        let selected = settings.method_controls(ui, program);
        if selected || enabled || range_changed || bpm_changed && settings.method == Method::Beats {
            request = settings.generate(program, sample, bounds);
        }
    } else if range_changed {
        settings.reslice_on_enable = true;
    }
    if let Some(request) = request {
        match Pending::start(ui, stamp, sample, bounds, request) {
            Ok(job) => {
                // Publish trim, Slice enable and generated cuts in one undo step.
                program.sliced = was_sliced;
                bounds = original;
                sample.pending = Some(job);
                settings.message = "";
            }
            Err(_) => settings.message = "Could not start analysis",
        }
    }
    if sample.pending.is_some() {
        ui.small("Analyzing…");
    } else if !settings.message.is_empty() {
        ui.small(settings.message);
    }
    ui.data_mut(|data| data.insert_temp(id, settings));
    bounds
}
