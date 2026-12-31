// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Aurora card and table interaction follow Nota at ea4778c2.

use crate::settings::loc;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

use eframe::egui::{self, ComboBox, Rect, Response, Sense, Stroke, Ui, Vec2, pos2};
use ndms_instruments::aurora_authoring::{
    BANK_NAMES, ImportedTable, TableEdit, WavetablePreview, read_embedded_previews, read_previews,
};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};

use super::{
    Card, Chain, envelope,
    fields::{Fields, PERCENT, Unit, dimmed, row, scrolled, tabs_with},
    filter_graph,
    parameters::Parameter,
    volt::wheel,
};
use crate::{
    browser::{BrowserAudio, kit_samples},
    theme,
};

pub(super) use ndms_instruments::aurora_authoring::KIND;
pub(super) use panels::envelope_target;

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
        Option<[f32; 2]>,
        Option<wheel::Route<'a>>,
    ),
    Rack(
        &'a [u8],
        &'a [f32],
        Option<[f32; 2]>,
        Option<wheel::Route<'a>>,
    ),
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
    errors: BTreeMap<(DeviceId, usize), String>,
    /// A file that this oscillator can load hangs over its column.
    dropping: [bool; 2],
}

impl Editor {
    pub(super) fn swap_view(&mut self, other: &mut Self) {
        // Pending imports stay with the active editor when an unused view is dropped.
        std::mem::swap(self, other);
        std::mem::swap(&mut self.jobs, &mut other.jobs);
        std::mem::swap(&mut self.errors, &mut other.errors);
    }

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
            errors: std::mem::take(&mut self.errors),
            ..Self::default()
        };
    }

    fn importing(&self, device: DeviceId, osc: usize) -> bool {
        self.jobs
            .iter()
            .any(|job| job.device == device && job.osc == osc)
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
        if ui.is_enabled()
            && matches!(source, Source::Rack(..))
            && let Some(command) = self.poll_import(ui.ctx(), None)
        {
            commands.push(command);
        }
        let (scope, live, wheels, wheel) = match source {
            Source::Track(live, wheels, wheel) => (
                live.map_or(&[][..], |(values, _, _)| values),
                live,
                wheels,
                wheel,
            ),
            Source::Rack(_, scope, wheels, wheel) => (scope, None, wheels, wheel),
        };
        let Some(mut controls) = Fields::new(card, chain, params, commands) else {
            return;
        };
        ui.push_id(("aurora", target.stamp.generation, target.device), |ui| {
            let mut clear = false;
            let titles = ["Osc", "Filter", "Env", "LFO", "Mod", "FX"];
            let tab = tabs_with(ui, &titles, |ui, tab| {
                let tables = [0, 1].map(|osc| self.table_name(&controls, osc));
                ui.label(theme::secondary(panels::summary(&controls, tab, tables)));
                clear = tab == 4
                    && ui
                        .button("Clear all")
                        .on_hover_text("Zero every route in the matrix")
                        .clicked();
            });
            if clear {
                panels::ROUTES.clear(&mut controls);
            }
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
            panels::global(ui, tab == 4, wheel, wheels, &mut controls);
        });
    }

    /// What an oscillator plays: the imported table, or one of the factory banks.
    fn table_name(&self, controls: &Fields<'_>, osc: usize) -> &str {
        let preview = &self.previews[osc];
        if preview.active && preview.frames > 0 {
            &preview.name
        } else {
            BANK_NAMES[(controls.value(TABLE[osc]) * 3.0).round() as usize]
        }
    }

    fn oscillator(&mut self, ui: &mut Ui, osc: usize, scope: &[f32], controls: &mut Fields<'_>) {
        // The whole column takes a dropped file (AuroraInstrumentCard.cs:740).
        let column = ui
            .push_id(osc, |ui| self.oscillator_controls(ui, osc, scope, controls))
            .response;
        let dropping = can_drop(ui, &column);
        if self.dropping[osc] != dropping {
            self.dropping[osc] = dropping;
            ui.ctx().request_repaint();
        }
        let factory = kit_samples::Drag::take(ui, column.rect)
            .filter(|source| source.stamp == controls.chain.session.stamp());
        if let Some(source) = factory {
            self.start_import(ui, osc, move || {
                let asset = source.sound.prepare()?;
                import_named_table(asset.path(), format!("{}.wav", source.sound.name()))
            });
        } else if let Some(result) = drop_path(ui, &column) {
            match result {
                Ok(path) => self.start_import(ui, osc, move || import_table(&path)),
                Err(error) => {
                    self.errors.insert((controls.card.id, osc), error);
                }
            }
        }
    }

    fn oscillator_controls(
        &mut self,
        ui: &mut Ui,
        osc: usize,
        scope: &[f32],
        controls: &mut Fields<'_>,
    ) {
        let bank = (controls.value(TABLE[osc]) * 3.0).round() as usize;
        let position = controls.value(POSITION[osc]) as f32;
        let position = scope
            .get(osc)
            .copied()
            .filter(|value| (0.0..=1.0).contains(value))
            .unwrap_or(position);
        let title = ["Oscillator 1", "Oscillator 2"][osc];
        let on = controls.on(ON[osc]);
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(title, 13.0));
            controls.toggle(ui, ON[osc], "Enabled");
        });
        let window = waveform_stack(ui, self.previews[osc].plots(bank), position, on);
        if self.dropping[osc] {
            ui.painter().rect_stroke(
                window.rect,
                4.0,
                Stroke::new(1.5, theme::color(theme::GREEN)),
                egui::StrokeKind::Inside,
            );
        }
        // Off: everything but the name and the switch takes the unavailable look.
        dimmed(ui, !on, |ui| {
            let frames = self.caption(ui, osc, position, controls);
            ui.horizontal_wrapped(|ui| self.table_menu(ui, osc, controls));
            let prefix = ["osc1", "osc2"][osc];
            row(ui, |ui| {
                controls.number(ui, POSITION[osc], "Position", Unit::Frame(frames));
                controls.scrolled_menu(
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
        if let Some(error) = self.errors.get(&(controls.card.id, osc)) {
            ui.colored_label(theme::color(theme::WARNING), error);
        }
    }

    /// What is happening to the table, or its frame and what moves it. Returns its frames.
    fn caption(&self, ui: &mut Ui, osc: usize, position: f32, controls: &Fields<'_>) -> usize {
        let preview = &self.previews[osc];
        let frames = if preview.active {
            preview.frames.max(1)
        } else {
            16
        };
        let frame = 1 + (position * (frames - 1) as f32).round() as usize;
        let text = if self.dropping[osc] {
            format!("Drop to load into Osc {}", osc + 1)
        } else if self.importing(controls.card.id, osc) {
            loc("Importing…").into()
        } else if preview.frames == 0 && !preview.name.is_empty() {
            format!("Missing table · {}", preview.name)
        } else {
            let source = panels::position_source(controls);
            let source = source.as_deref().unwrap_or("no modulation");
            if preview.active && preview.truncated {
                format!("Frame {frame}/{frames} · import shortened · {source}")
            } else {
                format!("Frame {frame}/{frames} · {source}")
            }
        };
        ui.label(theme::secondary(text));
        frames
    }

    fn table_menu(&mut self, ui: &mut Ui, osc: usize, controls: &mut Fields<'_>) {
        let device = controls.card.id;
        let bank = (controls.value(TABLE[osc]) * 3.0).round() as usize;
        let name = self.table_name(controls, osc).to_owned();
        let preview = &self.previews[osc];
        let mut import = false;
        let mut pick = None;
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
                        pick = Some(index);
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
                        !self.importing(device, osc),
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
        let steps = scrolled(ui, &table);
        if steps != 0 {
            pick = Some(bank.saturating_add_signed(-steps).min(BANK_NAMES.len() - 1));
        }
        if let Some(index) = pick {
            controls.set(TABLE[osc], index as f64 / 3.0);
            if preview.active {
                controls
                    .commands
                    .push(table_command(device, osc, TableEdit::UseCustom(false)));
            }
        }
        if import
            && let Some(path) = crate::chooser::FileDialog::new()
                .set_title(
                    [
                        "Import Oscillator 1 wavetable",
                        "Import Oscillator 2 wavetable",
                    ][osc],
                )
                .add_filter("Wavetable audio", AUDIO_EXTENSIONS)
                .pick_file()
        {
            self.start_import(ui, osc, move || import_table(&path));
        }
    }

    fn start_import(
        &mut self,
        ui: &Ui,
        osc: usize,
        import: impl FnOnce() -> Result<Arc<ImportedTable>, String> + Send + 'static,
    ) {
        // Each oscillator reads one file at a time, and the other one does not wait
        // (AuroraInstrumentCard.cs:499).
        let Some(target) = self.target else {
            return;
        };
        if self.importing(target.device, osc) {
            return;
        }
        self.errors.remove(&(target.device, osc));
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
            Err(error) => {
                self.errors.insert((target.device, osc), error.to_string());
            }
        }
    }

    pub(super) fn retain_track_imports(&mut self, session: &ProjectSession) {
        let available = |device| {
            session
                .song_midi_device(device)
                .is_some_and(|(_, stage, kind)| stage == DeviceKind::Instrument && kind == KIND)
        };
        self.jobs.retain(|job| available(job.device));
        self.errors.retain(|(device, _), _| available(*device));
    }

    /// Return one completed edit. Keep failures with the device so its card can show them.
    pub(super) fn poll_import(
        &mut self,
        ctx: &egui::Context,
        session: Option<&ProjectSession>,
    ) -> Option<Command> {
        let before = self.jobs.len();
        if let Some(session) = session {
            self.retain_track_imports(session);
        }
        let mut command = None;
        self.jobs.retain(|job| {
            if command.is_some() {
                return true;
            }
            let error = match job.result.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return true,
                Ok(Ok(table)) => {
                    command = Some(table_command(
                        job.device,
                        job.osc,
                        TableEdit::Install(table),
                    ));
                    return false;
                }
                Ok(Err(error)) => error,
                Err(mpsc::TryRecvError::Disconnected) => {
                    "Wavetable import did not complete.".into()
                }
            };
            self.errors.insert((job.device, job.osc), error);
            false
        });
        if self.jobs.len() != before {
            ctx.request_repaint();
        }
        command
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

/// Whether letting go here would load a table.
fn can_drop(ui: &Ui, column: &Response) -> bool {
    if !ui.is_enabled() || !ui.rect_contains_pointer(column.rect) {
        return false;
    }
    let browser = egui::DragAndDrop::payload::<BrowserAudio>(ui.ctx());
    browser.is_some_and(|audio| is_wavetable(&audio.0))
        || egui::DragAndDrop::has_payload_of_type::<kit_samples::Drag>(ui.ctx())
        || ui.input(|input| {
            let files = &input.raw.hovered_files;
            files
                .iter()
                .any(|file| file.path.as_deref().is_some_and(is_wavetable))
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
        // The first file that fits is read, and the rest of the drop is spent with it
        // (AuroraInstrumentCard.cs:541-549).
        let mut first = None;
        input.raw.dropped_files.retain(|file| {
            let path = file.path.as_ref().filter(|path| is_wavetable(path));
            if first.is_none() {
                first = path.cloned();
            }
            path.is_none()
        });
        first.map(Ok)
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
