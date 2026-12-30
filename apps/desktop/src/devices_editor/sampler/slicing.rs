// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// SamplerSlicePanel.cs and SamplerSliceGrid.cs at ea4778c2.

use crate::settings::loc;
use std::sync::{Arc, Weak, mpsc};

use eframe::egui::{self, ComboBox, DragValue, Ui};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, Stamp};

use super::{
    Bounds, Sample, SamplerPlayback, SamplerProgram, action, choose, explained, generate_cuts,
    setting, source,
};

#[derive(Default)]
pub(super) struct Window {
    previous: Option<(egui::Id, Stamp, Bounds, SamplerProgram)>,
    documents: Vec<(Weak<ProjectDocument>, bool)>,
    reslice_on_enable: bool,
    analyzed: Option<Bounds>,
    pub(super) draft: Option<Bounds>,
}

impl Window {
    fn needs_reslice(
        &mut self,
        owner: egui::Id,
        session: &ProjectSession,
        bounds: Bounds,
        program: &SamplerProgram,
    ) -> bool {
        let stamp = session.stamp();
        let analyzed = self.analyzed.take();
        if let Some((id, at, ..)) = &self.previous
            && *id == owner
            && *at == stamp
        {
            return false;
        }
        self.draft = None;
        let previous = self
            .previous
            .replace((owner, stamp, bounds, program.clone()));
        if previous.as_ref().is_some_and(|(id, ..)| *id != owner) {
            self.documents.clear();
        }
        let current = session.document_identity();
        self.documents.retain(|(doc, _)| doc.strong_count() > 0);
        if let Some((_, reslice)) = self.documents.iter().find(|(doc, _)| doc.ptr_eq(&current)) {
            self.reslice_on_enable = *reslice;
            return false;
        }
        let unchanged = previous
            .filter(|(id, _, _, saved)| *id == owner && saved == program && !session.can_redo());
        let trimmed = unchanged
            .as_ref()
            .is_some_and(|(_, _, old, _)| old.0[..2] != bounds.0[..2]);
        self.reslice_on_enable =
            !program.sliced && unchanged.is_some() && (trimmed || self.reslice_on_enable);
        self.documents.push((current, self.reslice_on_enable));
        program.sliced && trimmed && analyzed != Some(bounds)
    }

    pub(super) fn range_fields(
        &mut self,
        ui: &mut Ui,
        mut bounds: Bounds,
        frames: usize,
    ) -> Bounds {
        let drag = self.draft.take();
        ui.collapsing(loc("Range (frames)"), |ui| {
            for (marker, &(label, _)) in super::MARKERS.iter().enumerate() {
                let mut frame = drag.unwrap_or(bounds).0[marker];
                let edit = adjust(
                    ui,
                    label,
                    DragValue::new(&mut frame)
                        .range(bounds.limits(marker, frames))
                        .clamp_existing_to_range(false),
                );
                if edit.dragged() {
                    if edit.drag_started() || drag.is_some() {
                        self.draft = Some(bounds.at(marker, frame, frames));
                    }
                } else if edit.drag_stopped() {
                    if let Some(value) = drag {
                        bounds = value;
                    }
                } else if edit.changed() {
                    bounds = bounds.at(marker, frame, frames);
                }
            }
        });
        if self.draft != drag {
            ui.ctx().request_repaint();
        }
        bounds
    }
}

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
    bpm_drag: Option<(Stamp, f64)>,
    message: &'static str,
}

fn adjust(ui: &mut Ui, label: &str, field: DragValue<'_>) -> egui::Response {
    ui.horizontal_wrapped(|ui| {
        let label = setting(ui, label);
        ui.add(field.update_while_editing(false))
            .labelled_by(label.id)
    })
    .inner
}

fn committed(response: &egui::Response) -> bool {
    response.drag_stopped() || response.changed() && !response.dragged()
}

impl Settings {
    fn start(
        &mut self,
        ui: &Ui,
        stamp: Stamp,
        sample: &mut Sample,
        bounds: Bounds,
        request: Request,
    ) {
        match Pending::start(ui, stamp, sample, bounds, request) {
            Ok(job) => {
                sample.pending = Some(job);
                self.message = "";
            }
            Err(_) => self.message = "Could not start analysis",
        }
    }

    fn load(ui: &Ui, program: &SamplerProgram) -> Self {
        ui.data(|data| data.get_temp(ui.id().with("slice-tools")))
            .unwrap_or_else(|| Self::new(program))
    }

    fn store(self, ui: &Ui) {
        ui.data_mut(|data| data.insert_temp(ui.id().with("slice-tools"), self));
    }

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
            bpm_drag: None,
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
                regenerate |= committed(&adjust(
                    ui,
                    "Sensitivity",
                    DragValue::new(&mut self.sensitivity)
                        .speed(0.5)
                        .range(1..=100)
                        .suffix("%"),
                ));
            }
            Method::Regions => {
                regenerate |= committed(&adjust(
                    ui,
                    "Regions",
                    DragValue::new(&mut self.regions).range(2..=64),
                ));
            }
            Method::Beats => {
                ui.horizontal_wrapped(|ui| {
                    setting(ui, "Beat division");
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
        ui.horizontal_wrapped(|ui| {
            regenerate |= ui
                .add_enabled(
                    self.method != Method::Manual,
                    egui::Button::new(loc("Generate")),
                )
                .on_hover_text(loc("Rebuild generated cuts and keep manual cuts."))
                .clicked();
            if ui.button(loc("Clear cuts")).clicked() {
                program.set_cuts(Vec::new());
                self.message = "";
            }
        });
        regenerate
    }
}

pub(super) fn preview_grid(
    ui: &Ui,
    sample: &Sample,
    program: &SamplerProgram,
    bounds: Bounds,
) -> Option<SamplerProgram> {
    let mut settings = Settings::load(ui, program);
    if !matches!(settings.method, Method::Regions | Method::Beats) {
        return None;
    }
    let mut preview = program.clone();
    settings.generate(&mut preview, sample, bounds);
    Some(preview)
}

pub(super) fn update(
    ui: &mut Ui,
    session: &ProjectSession,
    sample: &mut Sample,
    program: &mut SamplerProgram,
    mut bounds: Bounds,
) -> Bounds {
    let stamp = session.stamp();
    if sample
        .window
        .needs_reslice(ui.id(), session, bounds, program)
    {
        sample.pending = None;
        let mut settings = Settings::load(ui, program);
        if let Some(request) = settings.generate(program, sample, bounds) {
            settings.start(ui, stamp, sample, bounds, request);
            ui.disable();
        }
        settings.store(ui);
        return bounds;
    }
    let Some(job) = sample
        .pending
        .take()
        .filter(|job| job.stamp == stamp && job.owner == ui.id())
    else {
        return bounds;
    };
    ui.disable();
    let mut settings = Settings::load(ui, program);
    match job.result.try_recv() {
        Ok(Analysis::Cuts(window, cuts)) => {
            program.sliced = true;
            sample.window.analyzed = Some(window);
            bounds = window;
            generate_cuts(program, bounds, cuts);
        }
        Ok(Analysis::Tempo(Some(bpm))) => {
            program.source_bpm = bpm;
            if program.sliced && settings.method == Method::Beats {
                settings.generate(program, sample, bounds);
            }
        }
        Ok(Analysis::Tempo(None)) => settings.message = "Tempo not found",
        Err(mpsc::TryRecvError::Empty) => {
            sample.pending = Some(job);
            return bounds;
        }
        Err(mpsc::TryRecvError::Disconnected) => settings.message = "Analysis stopped",
    }
    settings.store(ui);
    ui.ctx().request_repaint();
    bounds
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
    let mut settings = Settings::load(ui, program);
    let old_bpm = program.source_bpm;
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
    let mut request = action(ui, "Detect BPM").then_some(Request::Tempo);
    if old_bpm == 0. {
        if ui
            .button("Set 120 BPM")
            .on_hover_text(loc("Source BPM is unknown. Set a starting tempo to edit."))
            .clicked()
        {
            program.source_bpm = 120.;
        }
    } else {
        let mut bpm = settings
            .bpm_drag
            .take()
            .filter(|(at, _)| *at == stamp)
            .map_or(program.source_bpm, |(_, bpm)| bpm);
        let edit = adjust(
            ui,
            "Source BPM",
            DragValue::new(&mut bpm)
                .range(20.0..=400.0)
                .speed(0.5)
                .fixed_decimals(1)
                .suffix(" BPM"),
        );
        if edit.dragged() {
            settings.bpm_drag = Some((stamp, bpm));
        } else if committed(&edit) {
            program.source_bpm = bpm;
        }
        ui.horizontal_wrapped(|ui| {
            let halve = ui.add_enabled(old_bpm >= 40., egui::Button::new("÷2"));
            if explained(halve, "÷2").clicked() {
                program.source_bpm = old_bpm * 0.5;
            }
            let double = ui.add_enabled(old_bpm <= 200., egui::Button::new("×2"));
            if explained(double, "×2").clicked() {
                program.source_bpm = old_bpm * 2.;
            }
        });
    }
    let bpm_changed = old_bpm != program.source_bpm;
    if bpm_changed {
        settings.message = "";
    }
    let was_sliced = program.sliced;
    let toggled = explained(ui.checkbox(&mut program.sliced, loc("Slice")), "Slice").changed();
    if program.sliced {
        let enabled = toggled && (program.cuts().is_empty() || sample.window.reslice_on_enable);
        let selected = settings.method_controls(ui, program);
        if selected || enabled || range_changed || bpm_changed && settings.method == Method::Beats {
            request = settings.generate(program, sample, bounds);
        }
    }
    if let Some(request) = request {
        settings.start(ui, stamp, sample, bounds, request);
        if sample.pending.is_some() {
            // Publish trim, Slice enable and generated cuts in one undo step.
            program.sliced = was_sliced;
            bounds = original;
        }
    }
    if sample.pending.is_some() {
        ui.small(loc("Analyzing…"));
    } else if !settings.message.is_empty() {
        ui.small(settings.message);
    }
    settings.store(ui);
    bounds
}
