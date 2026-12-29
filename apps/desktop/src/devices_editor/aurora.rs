// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Aurora card and table interaction follow Nota at ea4778c2.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use eframe::egui::{self, ComboBox, Id, Rect, Response, Sense, Stroke, Ui, Vec2, pos2};
use ndms_instruments::aurora_authoring::{
    BANK_NAMES, ImportedTable, TableEdit, WavetablePreview, read_embedded_previews, read_previews,
};
use ndms_session::{Command, DeviceId, Stamp, TrackId};

use super::{Card, Chain, envelope, filter_graph, parameters::Parameter};
use crate::{
    browser::{BrowserAudio, kit_samples},
    mixer, theme,
};

pub(super) use ndms_instruments::aurora_authoring::KIND;

mod panels;
#[cfg(test)]
mod tests;

const TABLE: [&str; 2] = ["table", "osc2table"];
const POSITION: [&str; 2] = ["position", "osc2position"];
const ON: [&str; 2] = ["osc1on", "osc2on"];
const WARP: [&str; 2] = ["warp", "osc2warp"];
const AUDIO_EXTENSIONS: &[&str] = &["wav", "flac", "mp3"];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    stamp: Stamp,
    track: TrackId,
    device: DeviceId,
}

pub(super) enum Source<'a> {
    Track(Option<(&'a [f32], f64, &'a [f32])>),
    Rack(&'a [u8], &'a [f32]),
}

type Import = mpsc::Receiver<Result<Arc<ImportedTable>, String>>;

#[derive(Default)]
pub(super) struct Editor {
    target: Option<Target>,
    previews: [WavetablePreview; 2],
    preview_error: Option<String>,
    jobs: [Option<Import>; 2],
    errors: [Option<String>; 2],
}

impl Editor {
    pub(super) fn retain(
        &mut self,
        stamp: Stamp,
        track: Option<TrackId>,
        device: Option<DeviceId>,
    ) {
        if self.target.is_some_and(|target| {
            target.stamp != stamp || Some(target.track) != track || Some(target.device) != device
        }) {
            *self = Self::default();
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        commands: &mut Vec<Command>,
        source: Source<'_>,
    ) {
        let target = Target {
            stamp: chain.session.stamp(),
            track: chain.track,
            device: card.id,
        };
        if self.target != Some(target) {
            *self = Self::default();
            self.target = Some(target);
            let previews = match source {
                Source::Rack(bytes, _) => read_embedded_previews(bytes),
                Source::Track(_) => read_previews(chain.session.document(), card.value),
            };
            match previews {
                Ok(previews) => self.previews = previews,
                Err(error) => self.preview_error = Some(error.to_string()),
            }
        }
        let (scope, live) = match source {
            Source::Track(live) => (live.map_or(&[][..], |(values, _, _)| values), live),
            Source::Rack(_, scope) => (scope, None),
        };
        let importing = self.jobs.iter().any(Option::is_some);
        ui.push_id(("aurora", target.stamp.generation, target.device), |ui| {
            let tab_id = ui.id().with("tab");
            let mut tab = ui.data(|data| data.get_temp::<usize>(tab_id).unwrap_or_default());
            ui.horizontal_wrapped(|ui| {
                for (index, title) in ["Osc", "Filter", "Env", "LFO", "Mod", "FX"]
                    .into_iter()
                    .enumerate()
                {
                    ui.selectable_value(&mut tab, index, title);
                }
            });
            ui.data_mut(|data| data.insert_temp(tab_id, tab));
            let mut controls = Controls {
                card,
                chain,
                params,
                commands,
            };
            match tab {
                0 => {
                    if let Some(error) = &self.preview_error {
                        ui.colored_label(theme::color(theme::WARNING), error);
                    }
                    if ui.available_width() >= 440.0 {
                        ui.columns(2, |columns| {
                            for (osc, column) in columns.iter_mut().enumerate() {
                                self.oscillator(column, osc, scope, &mut controls);
                            }
                        });
                    } else {
                        for osc in 0..2 {
                            self.oscillator(ui, osc, scope, &mut controls);
                        }
                    }
                    panels::sub_and_unison(ui, &mut controls);
                }
                1 => {
                    filter_graph::show(
                        ui,
                        card,
                        chain,
                        params,
                        controls.commands,
                        live.map(|(_, rate, audio)| (rate, audio)),
                    );
                    panels::filters(ui, &mut controls);
                }
                2 => {
                    envelope::show(ui, card, chain, params, controls.commands, scope);
                    panels::envelopes(ui, &mut controls);
                }
                3 => panels::lfos(ui, chain, &mut controls),
                4 => panels::matrix(ui, &mut controls),
                5 => panels::effects(ui, &mut controls),
                _ => {}
            }
            panels::global(ui, tab == 4, &mut controls);
        });
        if importing && ui.is_enabled() {
            self.finish_imports(card.id, commands);
        }
    }

    fn oscillator(&mut self, ui: &mut Ui, osc: usize, scope: &[f32], controls: &mut Controls<'_>) {
        ui.push_id(osc, |ui| {
            let device = controls.card.id;
            let bank = (controls.value(TABLE[osc]) * 3.0).round() as usize;
            let position = controls.value(POSITION[osc]) as f32;
            let live_position = scope
                .get(osc)
                .copied()
                .filter(|value| (0.0..=1.0).contains(value));
            let preview = &self.previews[osc];
            ui.label(theme::strong(
                if osc == 0 {
                    "Oscillator 1"
                } else {
                    "Oscillator 2"
                },
                13.0,
            ));
            let response = waveform_stack(
                ui,
                preview.plots(bank),
                live_position.unwrap_or(position),
                controls.value(ON[osc]) >= 0.5,
            );
            let factory = kit_samples::Drag::take(ui, response.rect)
                .filter(|source| source.stamp == controls.chain.session.stamp());
            let dropped = if factory.is_none() {
                drop_path(ui, &response)
            } else {
                None
            };
            let name = if preview.active && preview.frames > 0 {
                &preview.name
            } else {
                BANK_NAMES[bank]
            };
            let mut import = false;
            let show_table = ComboBox::from_id_salt("table")
                .selected_text(name)
                .width(ui.available_width().min(180.0))
                .truncate()
                .show_ui(ui, |ui| {
                    for (index, name) in BANK_NAMES.iter().enumerate() {
                        if ui
                            .selectable_label(!preview.active && index == bank, *name)
                            .clicked()
                        {
                            controls.set(TABLE[osc], index as f64 / 3.0);
                            if preview.active {
                                controls.commands.push(table_command(
                                    device,
                                    osc,
                                    TableEdit::UseCustom(false),
                                ));
                            }
                            ui.close();
                        }
                    }
                    if preview.frames > 0 {
                        if ui.selectable_label(preview.active, &preview.name).clicked() {
                            if !preview.active {
                                controls.commands.push(table_command(
                                    device,
                                    osc,
                                    TableEdit::UseCustom(true),
                                ));
                            }
                            ui.close();
                        }
                        if ui.button("Remove imported table").clicked() {
                            controls
                                .commands
                                .push(table_command(device, osc, TableEdit::Clear));
                            ui.close();
                        }
                    }
                    ui.separator();
                    import = ui
                        .add_enabled(
                            self.jobs.iter().all(Option::is_none),
                            egui::Button::new("Import…"),
                        )
                        .clicked();
                    if import {
                        ui.close();
                    }
                });
            if !preview.name.is_empty() {
                show_table.response.on_hover_text(&preview.name);
            }
            let frames = if preview.active {
                preview.frames.max(1)
            } else {
                16
            };
            let frame =
                1 + (live_position.unwrap_or(position) * (frames - 1) as f32).round() as usize;
            ui.label(theme::secondary(
                if preview.frames == 0 && !preview.name.is_empty() {
                    format!("Missing table · {}", preview.name)
                } else if preview.active && preview.truncated {
                    format!("Frame {frame}/{frames} · import shortened")
                } else {
                    format!("Frame {frame}/{frames}")
                },
            ));
            if self.jobs[osc].is_some() {
                ui.label(theme::secondary("Importing…"));
            }
            if let Some(error) = &self.errors[osc] {
                ui.colored_label(theme::color(theme::WARNING), error);
            }
            if let Some(source) = factory {
                self.start_import(ui, osc, move || {
                    let asset = source.sound.prepare()?;
                    import_named_table(asset.path(), format!("{}.wav", source.sound.name()))
                });
            } else if let Some(result) = dropped {
                match result {
                    Ok(path) => self.start_import(ui, osc, move || import_table(&path)),
                    Err(error) => self.errors[osc] = Some(error),
                }
            } else if import
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_title(if osc == 0 {
                        "Import Oscillator 1 wavetable"
                    } else {
                        "Import Oscillator 2 wavetable"
                    })
                    .add_filter("Wavetable audio", AUDIO_EXTENSIONS)
                    .pick_file()
            {
                self.start_import(ui, osc, move || import_table(&path));
            }
            controls.toggle(ui, ON[osc], "Enabled");
            controls.number(ui, POSITION[osc], "Position");
            let prefix = if osc == 0 { "osc1" } else { "osc2" };
            controls.choice(
                ui,
                &format!("{prefix}warpmode"),
                "Warp mode",
                &["Off", "Sync", "Bend", "PWM", "Fold"],
            );
            for (id, label) in [(WARP[osc], "Warp"), (&format!("{prefix}level"), "Level")] {
                controls.number(ui, id, label);
            }
            for (id, label, radius, unit) in [
                ("oct", "Octave", 3.0, ""),
                ("semi", "Semitone", 12.0, ""),
                ("detune", "Detune", 50.0, "¢"),
            ] {
                controls.scaled(ui, &format!("{prefix}{id}"), label, -radius, radius, unit);
            }
        });
    }

    fn start_import(
        &mut self,
        ui: &Ui,
        osc: usize,
        import: impl FnOnce() -> Result<Arc<ImportedTable>, String> + Send + 'static,
    ) {
        if self.jobs.iter().any(Option::is_some) {
            self.errors[osc] = Some("Wait for the current wavetable import to finish.".into());
            return;
        }
        self.errors[osc] = None;
        let (sender, receiver) = mpsc::channel();
        let ctx = ui.ctx().clone();
        match std::thread::Builder::new()
            .name("aurora-wavetable".into())
            .spawn(move || {
                if sender.send(import()).is_ok() {
                    ctx.request_repaint();
                }
            }) {
            Ok(_) => self.jobs[osc] = Some(receiver),
            Err(error) => self.errors[osc] = Some(error.to_string()),
        }
    }

    fn finish_imports(&mut self, device: DeviceId, commands: &mut Vec<Command>) {
        for (osc, job) in self.jobs.iter_mut().enumerate() {
            let Some(receiver) = job else { continue };
            match receiver.try_recv() {
                Ok(Ok(table)) => {
                    commands.push(table_command(device, osc, TableEdit::Install(table)))
                }
                Ok(Err(error)) => self.errors[osc] = Some(error),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.errors[osc] = Some("Wavetable import did not complete.".into());
                }
                Err(mpsc::TryRecvError::Empty) => continue,
            }
            *job = None;
        }
    }
}

fn import_table(path: &Path) -> Result<Arc<ImportedTable>, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    import_named_table(path, name)
}

fn import_named_table(path: &Path, name: String) -> Result<Arc<ImportedTable>, String> {
    let decoded = ndms_import::aurora::read_wavetable(path).map_err(|error| error.to_string())?;
    ImportedTable::new(
        name,
        decoded.samples,
        decoded.origin,
        decoded.truncated_length,
        decoded.truncated_frames,
    )
    .map(Arc::new)
    .map_err(|error| error.to_string())
}

fn table_command(device: DeviceId, osc: usize, edit: TableEdit) -> Command {
    Command::EditAuroraWavetable { device, osc, edit }
}

fn is_wavetable(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

fn drop_path(ui: &Ui, response: &Response) -> Option<Result<PathBuf, String>> {
    if !ui.is_enabled() {
        return None;
    }
    if response.dnd_hover_payload::<BrowserAudio>().is_some()
        && let Some(path) = response.dnd_release_payload::<BrowserAudio>()
    {
        return Some(if is_wavetable(&path.0) {
            Ok(path.0.clone())
        } else {
            Err("Choose a WAV, FLAC, or MP3 file.".into())
        });
    }
    let point = ui.input(|input| input.pointer.hover_pos());
    #[cfg(any(target_os = "macos", windows))]
    let point = crate::midi_drop::native_drop_position(ui.ctx()).unwrap_or(point);
    let point = point?;
    if !ui.clip_rect().intersect(response.rect).contains(point)
        || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
    {
        return None;
    }
    ui.input_mut(|input| {
        let mut selected = Vec::new();
        input.raw.dropped_files.retain(|file| {
            if let Some(path) = file.path.as_ref().filter(|path| is_wavetable(path)) {
                selected.push(path.clone());
                false
            } else {
                true
            }
        });
        match selected.len() {
            0 => None,
            1 => selected.pop().map(Ok),
            _ => Some(Err("Drop one wavetable per oscillator.".into())),
        }
    })
}

fn waveform_stack<const N: usize>(
    ui: &mut Ui,
    plots: &[[f32; N]],
    position: f32,
    on: bool,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 96.0), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Wavetable"));
    if !ui.is_rect_visible(rect) || rect.width() < 20.0 || plots.is_empty() {
        return response;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::color(theme::WELL));
    let plot = Rect::from_min_max(
        rect.min + Vec2::new(6.0, 8.0),
        rect.max - Vec2::new(6.0, 8.0),
    );
    let depth = plot.width().min(96.0) * 0.32;
    let line = |frame: &[f32; N], position: f32, stroke| {
        let origin = pos2(
            plot.left() + depth * position,
            plot.bottom() - 20.0 - 42.0 * position,
        );
        let points = frame
            .iter()
            .enumerate()
            .map(|(i, sample)| {
                pos2(
                    origin.x + (plot.width() - depth) * i as f32 / (N - 1) as f32,
                    origin.y - 16.0 * sample,
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    let last = plots.len() - 1;
    let frame = |pos: f32| pos * last as f32;
    for index in 0..=last.min(7) {
        let depth = index as f32 / last.clamp(1, 7) as f32;
        line(
            &plots[frame(depth).round() as usize],
            depth,
            Stroke::new(1.0, theme::color(theme::LINE)),
        );
    }
    let pick = frame(position);
    let first = pick.floor() as usize;
    let second = (first + 1).min(last);
    let wave =
        std::array::from_fn(|i| egui::lerp(plots[first][i]..=plots[second][i], pick.fract()));
    line(
        &wave,
        position,
        Stroke::new(
            2.0,
            theme::color(if on { theme::SELECTED } else { theme::MUTED }),
        ),
    );
    response
}

struct Controls<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    commands: &'a mut Vec<Command>,
}

impl Controls<'_> {
    fn parameter(&self, id: &str) -> Option<&Parameter> {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == KIND)?;
        self.params.get(
            registration
                .parameters
                .iter()
                .position(|parameter| parameter.id == id)?,
        )
    }

    fn value(&self, id: &str) -> f64 {
        self.parameter(id)
            .map_or(0.0, |param| param.value().clamp(0.0, 1.0))
    }

    fn set(&mut self, id: &str, value: f64) {
        if let Some(param) = self.parameter(id)
            && (self.value(id) - value).abs() > 1.0e-7
        {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index: param.index,
                value,
            });
        }
    }

    fn toggle(&mut self, ui: &mut Ui, id: &str, label: &str) {
        let mut checked = self.value(id) >= 0.5;
        if ui.checkbox(&mut checked, label).changed() {
            self.set(id, f64::from(u8::from(checked)));
        }
    }

    fn number(&mut self, ui: &mut Ui, id: &str, label: &str) {
        self.scaled(ui, id, label, 0.0, 100.0, "%");
    }

    fn scaled(&mut self, ui: &mut Ui, id: &str, label: &str, min: f64, max: f64, unit: &str) {
        ui.push_id(id, |ui| {
            ui.horizontal_wrapped(|ui| {
                let value = self.value(id) * (max - min) + min;
                let label = if unit.is_empty() {
                    label.into()
                } else {
                    format!("{label} · {unit}")
                };
                ui.label(&label);
                let (changed, response, touch) = mixer::number_response_with_touch(
                    ui,
                    value,
                    min..=max,
                    (max - min) / 250.0,
                    0,
                    &label,
                );
                if let Some(param) = self.parameter(id)
                    && self.chain.session.device_id(
                        self.chain.track,
                        self.card.stage,
                        self.card.slot,
                    ) == Some(self.card.id)
                {
                    super::parameters::record_touch(
                        ui,
                        self.card,
                        self.chain,
                        param.index,
                        touch.map(|(next, released)| ((next - min) / (max - min), released)),
                    );
                    super::parameters::instrument_control(
                        ui,
                        &response,
                        self.card,
                        self.chain,
                        param.index,
                    );
                }
                if let Some(next) = changed {
                    self.set(id, (next - min) / (max - min));
                }
            });
        });
    }

    fn choice(&mut self, ui: &mut Ui, id: &str, label: &str, options: &[&str]) {
        let limit = (options.len() - 1) as f64;
        let mut selected = (self.value(id) * limit).round() as usize;
        let response = ComboBox::from_id_salt(Id::new(id))
            .selected_text(options[selected])
            .width(ui.available_width().min(142.0))
            .truncate()
            .show_index(ui, &mut selected, options.len(), |index| options[index])
            .on_hover_text(label);
        ui.label(theme::secondary(label));
        if response.changed() {
            self.set(id, selected as f64 / limit);
        }
    }
}
