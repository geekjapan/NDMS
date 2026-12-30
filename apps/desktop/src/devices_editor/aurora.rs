// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Aurora card and table interaction follow Nota at ea4778c2.

use crate::settings::loc;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use eframe::egui::{self, ComboBox, Rect, Response, Sense, Stroke, Ui, Vec2, pos2};
use ndms_instruments::aurora_authoring::{
    BANK_NAMES, ImportedTable, TableEdit, WavetablePreview, read_embedded_previews, read_previews,
};
use ndms_session::{Command, DeviceId, Stamp, TrackId};

use super::{
    Card, Chain, envelope,
    fields::{Fields, PERCENT, Unit, row, tabs},
    filter_graph,
    parameters::Parameter,
    volt::wheel,
};
use crate::{
    browser::{BrowserAudio, kit_samples},
    theme,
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
    Track(
        Option<(&'a [f32], f64, &'a [f32])>,
        Option<wheel::Route<'a>>,
    ),
    Rack(&'a [u8], &'a [f32], Option<wheel::Route<'a>>),
}

/// A file being read for an oscillator. It belongs to the device, not to a revision of the song
/// or to the open card (AuroraInstrumentCard.cs:501-523).
struct Import {
    generation: u64,
    device: DeviceId,
    osc: usize,
    result: mpsc::Receiver<Result<Arc<ImportedTable>, String>>,
}

#[derive(Default)]
pub(super) struct Editor {
    target: Option<Target>,
    previews: [WavetablePreview; 2],
    preview_error: Option<String>,
    jobs: Vec<Import>,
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
            self.reset(None, stamp);
        }
    }

    fn reset(&mut self, target: Option<Target>, stamp: Stamp) {
        self.jobs.retain(|job| job.generation == stamp.generation);
        *self = Self {
            target,
            jobs: std::mem::take(&mut self.jobs),
            ..Self::default()
        };
    }

    fn importing(&self, device: DeviceId, osc: Option<usize>) -> bool {
        self.jobs
            .iter()
            .any(|job| job.device == device && osc.is_none_or(|osc| job.osc == osc))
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
            self.reset(Some(target), target.stamp);
            let previews = match source {
                Source::Rack(bytes, ..) => read_embedded_previews(bytes),
                Source::Track(..) => read_previews(chain.session.document(), card.value),
            };
            match previews {
                Ok(previews) => self.previews = previews,
                Err(error) => self.preview_error = Some(error.to_string()),
            }
        }
        if ui.is_enabled() {
            self.finish_imports(|_| true, commands);
        }
        let (scope, live, wheel) = match source {
            Source::Track(live, wheel) => {
                (live.map_or(&[][..], |(values, _, _)| values), live, wheel)
            }
            Source::Rack(_, scope, wheel) => (scope, None, wheel),
        };
        let Some(mut controls) = Fields::new(card, chain, params, commands) else {
            return;
        };
        ui.push_id(("aurora", target.stamp.generation, target.device), |ui| {
            let tab = tabs(ui, &["Osc", "Filter", "Env", "LFO", "Mod", "FX"]);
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
            panels::global(ui, tab == 4, wheel, &mut controls);
        });
    }

    fn oscillator(&mut self, ui: &mut Ui, osc: usize, scope: &[f32], controls: &mut Fields<'_>) {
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
                        if ui.button(loc("Remove imported table")).clicked() {
                            controls
                                .commands
                                .push(table_command(device, osc, TableEdit::Clear));
                            ui.close();
                        }
                    }
                    ui.separator();
                    import = ui
                        .add_enabled(
                            !self.importing(device, None),
                            egui::Button::new(loc("Import…")),
                        )
                        .clicked();
                    if import {
                        ui.close();
                    }
                });
            let mut table = show_table.response;
            if !preview.name.is_empty() {
                table = table.on_hover_text(&preview.name);
            }
            controls.control(ui, &table, TABLE[osc]);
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
            if self.importing(device, Some(osc)) {
                ui.label(theme::secondary(loc("Importing…")));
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
            let prefix = if osc == 0 { "osc1" } else { "osc2" };
            row(ui, |ui| {
                controls.number(ui, POSITION[osc], "Position", Unit::Frame(frames));
                controls.menu(
                    ui,
                    &format!("{prefix}warpmode"),
                    "Warp mode",
                    &["Off", "Sync", "Bend", "PWM", "Fold"],
                );
                controls.number(ui, WARP[osc], "Warp", PERCENT);
                controls.number(ui, &format!("{prefix}level"), "Level", PERCENT);
            });
            row(ui, |ui| {
                for (id, caption, radius, unit) in [
                    ("oct", "Octave", 3.0, ""),
                    ("semi", "Semi", 12.0, ""),
                    ("detune", "Fine", 50.0, "c"),
                ] {
                    let unit = Unit::Range(-radius, radius, unit, 0);
                    controls.number(ui, &format!("{prefix}{id}"), caption, unit);
                }
            });
        });
    }

    fn start_import(
        &mut self,
        ui: &Ui,
        osc: usize,
        import: impl FnOnce() -> Result<Arc<ImportedTable>, String> + Send + 'static,
    ) {
        let Some(target) = self.target else {
            return;
        };
        if self.importing(target.device, None) {
            self.errors[osc] = Some("Wait for the current wavetable import to finish.".into());
            return;
        }
        self.errors[osc] = None;
        let (sender, result) = mpsc::channel();
        let ctx = ui.ctx().clone();
        match std::thread::Builder::new()
            .name("aurora-wavetable".into())
            .spawn(move || {
                if sender.send(import()).is_ok() {
                    ctx.request_repaint();
                }
            }) {
            Ok(_) => self.jobs.push(Import {
                generation: target.stamp.generation,
                device: target.device,
                osc,
                result,
            }),
            Err(error) => self.errors[osc] = Some(error.to_string()),
        }
    }

    /// Hand over the tables that were read, for the devices that can still take them.
    pub(super) fn finish_imports(
        &mut self,
        mut available: impl FnMut(DeviceId) -> bool,
        commands: &mut Vec<Command>,
    ) {
        let shown = self.target.map(|target| target.device);
        self.jobs.retain(|job| {
            if !available(job.device) {
                return false;
            }
            let error = match job.result.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return true,
                Ok(Ok(table)) => {
                    let edit = TableEdit::Install(table);
                    commands.push(table_command(job.device, job.osc, edit));
                    return false;
                }
                Ok(Err(error)) => error,
                Err(mpsc::TryRecvError::Disconnected) => {
                    "Wavetable import did not complete.".into()
                }
            };
            if shown == Some(job.device) {
                self.errors[job.osc] = Some(error);
            }
            false
        });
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
    // AuroraTableView.cs:35-46
    let ink = theme::role(if on { "VizInk" } else { "TextDisabled" });
    for index in 0..=last.min(7) {
        let depth = index as f32 / last.clamp(1, 7) as f32;
        let wash = if on {
            [0x28, 0x40, 0x60, 0x88][index * 4 / (last.min(7) + 1)]
        } else {
            0xFF
        };
        line(
            &plots[frame(depth).round() as usize],
            depth,
            Stroke::new(1.0, ink.gamma_multiply_u8(wash)),
        );
    }
    let pick = frame(position);
    let first = pick.floor() as usize;
    let second = (first + 1).min(last);
    let wave =
        std::array::from_fn(|i| egui::lerp(plots[first][i]..=plots[second][i], pick.fract()));
    line(&wave, position, Stroke::new(2.0, ink));
    response
}
