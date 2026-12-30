// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from MosaicCreateWindow.cs and MainWindow.Mosaic.cs at ea4778c2.

//! "Create multisample": shows how the files of a folder map to instruments, lets the user
//! correct the octave and the key range, and then saves one Mosaic preset for each instrument.

use std::collections::BTreeSet;
use std::path::PathBuf;

use eframe::egui::{self, Color32, Context, RichText, ScrollArea, Ui, vec2};
use ndms_instruments::MosaicZoneLayout;
use ndms_mcp::{
    MultisampleOptions, MultisampleSheet, NoteOrigin, SheetFile, SheetInstrument,
    multisample_note_name, multisample_title,
};
use ndms_session::{
    Command, DeviceId, DeviceKind, PreparedFactoryMosaicPreset, ProjectSession, Stamp, TrackId,
};

use crate::browser::device_drop::{
    Placement, RackPlacement, RackTarget, Source, Target, unfrozen_track_node,
};
use crate::devices_editor::show_mosaic_mapping;
use crate::settings::{Translation, loc};
use crate::{Desktop, theme};

mod files;
pub(crate) mod saved;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use files::Gate;
use files::{Created, Draft, Found, Job, Load, PreviewDestination, PreviewTarget, Samples};
pub(crate) use files::{is_audio, prepare_single};

const REQUEST: &str = "create-multisample";
pub(crate) const PRESETS: &str = "Mosaic Packs";
const ROW: f32 = 18.0;
const INSTRUMENT: f32 = 34.0;

/// Files or folders to map.
#[derive(Clone)]
pub(crate) struct Request {
    pub(crate) stamp: Stamp,
    pub(crate) inputs: Vec<PathBuf>,
    /// The Mosaic card that they were dropped on.
    pub(crate) card: Option<Card>,
    /// Chosen in the browser, so the files must be in an approved folder.
    pub(crate) from_library: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Card {
    Track(TrackId),
    Chain {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
    },
}

impl Card {
    /// The Mosaic that takes the first preset. One in a rack leaves it to a new track.
    fn track(self, session: &ProjectSession) -> Option<TrackId> {
        let Self::Track(track) = self else {
            return None;
        };
        let instrument = &unfrozen_track_node(session, track)?["instrument"];
        let hosted = instrument["pluginId"]
            .as_str()
            .is_some_and(|id| !id.is_empty());
        (instrument["kind"] == 17 && !hosted).then_some(track)
    }

    /// Where an SFZ in the dropped folder goes.
    fn sfz(self, session: &ProjectSession) -> Option<Target> {
        match self {
            Self::Track(track) => Some(Target::Track {
                track,
                scene: 0,
                placement: Placement::ActivateInstrument,
            }),
            Self::Chain {
                rack,
                outer_chain,
                chain,
            } => {
                let outer = session.rack_state(rack).ok()?;
                let kind = match outer_chain {
                    Some(index) => outer.chains.get(index)?.instrument.payload.rack()?.kind,
                    None => outer.kind,
                };
                let track = (0..)
                    .map_while(|index| session.track_id(index))
                    .find(|track| {
                        session.device_id(*track, DeviceKind::Instrument, 0) == Some(rack)
                    })?;
                Some(Target::Rack {
                    track,
                    rack: RackTarget {
                        device: rack,
                        outer_chain,
                        kind,
                        placement: RackPlacement::Chain(chain),
                    },
                })
            }
        }
    }
}

impl Request {
    pub(crate) fn queue(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(REQUEST.into(), Some(self)));
        ctx.request_repaint();
    }

    pub(crate) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(REQUEST.into()).flatten())
    }

    fn folder(&self) -> String {
        let folder = match self.inputs.as_slice() {
            [input] if input.is_dir() => Some(input.as_path()),
            inputs => inputs.first().and_then(|input| input.parent()),
        };
        let name = folder.map(files::name).unwrap_or_default();
        if name.trim().is_empty() {
            return loc("Multisamples").into();
        }
        name
    }
}

enum Phase {
    Reading(Job<Found>),
    Mapped,
    Creating(Job<Created>),
    Failed(String),
}

enum Outcome {
    Open,
    Close,
    Create,
    Sfz(PathBuf),
    Created(Box<Created>),
}

struct Window {
    request: Request,
    folder: String,
    phase: Phase,
    samples: Option<Samples>,
    sheet: Option<MultisampleSheet>,
    options: MultisampleOptions,
    /// What the pitch detector heard, and the octave it chose.
    verdict: (i16, String),
    selected: usize,
    skipped: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Creator(Option<Window>);

impl Window {
    fn new(ctx: &Context, request: Request, approved: Vec<PathBuf>) -> Self {
        let inputs = request.inputs.clone();
        let sfz = request.card.is_some();
        let job = Job::start(ctx, move |progress| {
            files::find(&inputs, &approved, sfz, progress)
        });
        Self {
            folder: request.folder(),
            request,
            phase: job.map_or_else(Phase::Failed, Phase::Reading),
            samples: None,
            sheet: None,
            options: MultisampleOptions::default(),
            verdict: Default::default(),
            selected: 0,
            skipped: BTreeSet::new(),
        }
    }

    fn poll(&mut self) -> Outcome {
        match &self.phase {
            Phase::Reading(job) => match job.poll() {
                None => {}
                Some(Ok(Found::Sfz(path))) => return Outcome::Sfz(path),
                Some(Ok(Found::Samples(samples))) => {
                    self.samples = Some(samples);
                    self.phase = Phase::Mapped;
                    self.map();
                    // The octave stays when another option changes.
                    let sheet = self.sheet.as_ref().expect("a mapping");
                    self.verdict = (sheet.octave_shift, sheet.octave_note.clone());
                    self.options.octave = Some(sheet.octave_shift);
                }
                Some(Err(error)) => self.phase = Phase::Failed(error),
            },
            Phase::Creating(job) => match job.poll() {
                None => {}
                Some(Ok(created)) => return Outcome::Created(Box::new(created)),
                Some(Err(error)) => self.phase = Phase::Failed(error),
            },
            Phase::Mapped | Phase::Failed(_) => {}
        }
        Outcome::Open
    }

    fn map(&mut self) {
        let Some(samples) = &self.samples else {
            return;
        };
        let sheet = MultisampleSheet::map(&samples.names, &samples.pitches, self.options);
        self.selected = self.selected.min(sheet.instruments.len().saturating_sub(1));
        self.sheet = Some(sheet);
    }

    fn instruments(&self) -> &[SheetInstrument] {
        self.sheet.as_ref().map_or(&[], |sheet| &sheet.instruments)
    }

    fn chosen(&self) -> impl Iterator<Item = &SheetInstrument> {
        let chosen =
            |found: &&SheetInstrument| found.has_samples() && !self.skipped.contains(&found.stem);
        self.instruments().iter().filter(chosen)
    }

    /// The presets of the chosen instruments. The project takes the first one, without the place
    /// of the files on this computer.
    fn drafts(&self, samples_folder: Option<&std::path::Path>) -> Option<(Vec<Draft>, Load)> {
        let samples = self.samples.as_ref()?;
        let source = match self.request.inputs.as_slice() {
            [input] => {
                let input = input.canonicalize().unwrap_or_else(|_| input.clone());
                files::reference(&input, samples_folder)
            }
            _ => String::new(),
        };
        let name = |found: &SheetInstrument| {
            if self.instruments().len() == 1 {
                multisample_title(&self.folder.replace(' ', "_"))
            } else {
                multisample_title(&found.stem)
            }
        };
        let path = |found: &SheetInstrument, slot: usize| &samples.paths[found.samples()[slot]];
        let first = self.chosen().next()?;
        let load = Load {
            program: first.program(&name(first), &self.folder, |slot| {
                format!("{}{slot}", ndms_instruments::MOSAIC_SAMPLE_PREFIX)
            }),
            samples: (0..first.samples().len())
                .map(|slot| path(first, slot).clone())
                .collect(),
        };
        let drafts = self.chosen().map(|found| {
            let name = name(found);
            Draft {
                program: found.program(&name, &source, |slot| {
                    files::reference(path(found, slot), samples_folder)
                }),
                name,
            }
        });
        Some((drafts.collect(), load))
    }

    fn create(
        &mut self,
        ctx: &Context,
        presets: Option<PathBuf>,
        samples: Option<PathBuf>,
        session: &ProjectSession,
        track: Option<TrackId>,
    ) {
        let Some((drafts, load)) = self.drafts(samples.as_deref()) else {
            return;
        };
        let Some(presets) = presets else {
            self.phase = Phase::Failed(loc("The preset folder is not available.").into());
            return;
        };
        let target = Some(PreviewTarget {
            snapshot: session.command_snapshot(),
            destination: match track {
                Some(track) => PreviewDestination::Replace(track),
                None => PreviewDestination::NewTrack(session.reserve_track()),
            },
        });
        let folder = presets.join(PRESETS).join(files::file_name(&self.folder));
        let job = Job::start(ctx, move |progress| {
            files::create(&folder, &drafts, &load, target, progress)
        });
        self.phase = job.map_or_else(Phase::Failed, Phase::Creating);
    }

    fn show(&mut self, ctx: &Context, destination: &str) -> Outcome {
        let screen = ctx.content_rect().size();
        let size = vec2(860.0, 520.0).min(screen - vec2(40.0, 60.0));
        let mut outcome = Outcome::Open;
        let tr = Translation::shared(ctx);
        let modal = egui::Modal::new("create-multisample".into()).show(ctx, |ui| {
            ui.set_width(size.x);
            ui.horizontal(|ui| {
                ui.label(theme::strong(loc("Create multisample"), 14.0));
                ui.label(theme::secondary(&self.folder));
                if let Some(samples) = &self.samples {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let size_text = bytes(samples.bytes);
                        let summary = if samples.names.len() == 1 {
                            tr.format("1 file · {0}", &[&size_text])
                        } else {
                            tr.format(
                                "{0} files · {1}",
                                &[&samples.names.len().to_string(), &size_text],
                            )
                        };
                        ui.label(theme::secondary(summary));
                    });
                }
            });
            ui.separator();
            let height = size.y - 96.0;
            let editable = matches!(self.phase, Phase::Mapped);
            ui.allocate_ui(vec2(size.x, height), |ui| {
                ui.set_min_height(height);
                if self.sheet.is_none() {
                    self.show_reading(ui);
                    return;
                }
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(232.0);
                            self.show_choices(ui, height);
                        });
                        ui.separator();
                        ui.vertical(|ui| self.show_instrument(ui, height));
                    });
                });
            });
            ui.separator();
            outcome = self.show_footer(ui, destination);
        });
        let escape = modal.is_top_modal
            && !modal.any_popup_open
            && ctx.input(|input| input.key_pressed(egui::Key::Escape));
        if escape { self.cancel() } else { outcome }
    }

    /// Presets that are written stay. Only loading one into the project stops.
    fn cancel(&self) -> Outcome {
        if let Phase::Creating(job) = &self.phase {
            job.cancel();
            return Outcome::Open;
        }
        Outcome::Close
    }

    fn show_reading(&self, ui: &mut Ui) {
        let tr = Translation::shared(ui.ctx());
        ui.vertical_centered(|ui| match &self.phase {
            Phase::Reading(job) => {
                let (done, total) = job.progress.counts();
                ui.add_space(ui.available_height() * 0.4);
                ui.spinner();
                ui.label(match total {
                    0 if done == 0 => loc("Reading the files…").to_owned(),
                    0 => format!("{} {done}", loc("Reading the files…")),
                    _ => tr.format(
                        "Finding notes in the samples… {0} / {1}",
                        &[&done.to_string(), &total.to_string()],
                    ),
                });
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            Phase::Failed(error) => {
                ui.add_space(ui.available_height() * 0.4);
                ui.colored_label(theme::color(theme::WARNING), error);
            }
            Phase::Mapped | Phase::Creating(_) => {}
        });
    }

    fn show_choices(&mut self, ui: &mut Ui, height: f32) {
        ui.spacing_mut().item_spacing.y = 4.0;
        heading(ui, loc("Instruments"), loc("by name stem"));
        let Some(sheet) = &self.sheet else {
            return;
        };
        if sheet.instruments.is_empty() {
            ui.label(theme::secondary(loc(
                "There are no audio files here. Use WAV, AIFF, FLAC or MP3 samples.",
            )));
        }
        let mut selected = self.selected;
        ScrollArea::vertical()
            .id_salt("multisample-instruments")
            .max_height((height - 236.0).max(76.0))
            .auto_shrink([false, true])
            .show_rows(ui, INSTRUMENT, sheet.instruments.len(), |ui, rows| {
                for index in rows {
                    let found = &sheet.instruments[index];
                    ui.horizontal(|ui| {
                        let mut wanted = !self.skipped.contains(&found.stem);
                        let choice = ui.add(egui::Checkbox::without_text(&mut wanted));
                        choice.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                true,
                                wanted,
                                format!("Create {}", found.stem),
                            )
                        });
                        if choice.changed() {
                            if wanted {
                                self.skipped.remove(&found.stem);
                            } else {
                                self.skipped.insert(found.stem.clone());
                            }
                        }
                        if instrument_row(ui, found, index == selected).clicked() {
                            selected = index;
                        }
                    });
                }
            });
        self.selected = selected;
        let found = sheet.instruments.get(selected);
        let mut options = self.options;

        ui.add_space(6.0);
        heading(ui, loc("Octave"), "");
        ui.horizontal(|ui| {
            for (label, octave) in [("C4 = 60", 0), ("C3 = 60", 12)] {
                let chosen = (options.octave == Some(12)) == (octave == 12);
                if ui.selectable_label(chosen, label).clicked() {
                    options.octave = Some(octave);
                }
            }
        });
        let (octave, note) = &self.verdict;
        let note = if note.is_empty() || options.octave != Some(*octave) {
            loc("The names are taken as written (C4 = 60).")
        } else {
            note
        };
        ui.label(theme::secondary(note).size(11.0));

        ui.add_space(6.0);
        heading(ui, loc("Mapping"), "");
        pair(ui, loc("Edge zone stretch"), |ui| {
            if ui.small_button("+").clicked() {
                options.edge = (options.edge + 1).min(48);
            }
            ui.label(theme::digits(format!("±{} st", options.edge), 11.0));
            if ui.small_button("−").clicked() {
                options.edge = (options.edge - 1).max(0);
            }
        });
        let layers = found.map_or(&[][..], |found| &found.layers);
        pair(ui, loc("Velocity layers"), |ui| {
            let text = match layers {
                [] | [_] => loc("one layer").to_owned(),
                layers => {
                    let layers: Vec<_> = layers
                        .iter()
                        .map(|(name, [low, high])| format!("{name} {low}–{high}"))
                        .collect();
                    layers.join(" · ")
                }
            };
            ui.add(egui::Label::new(theme::digits(&text, 11.0)).truncate())
                .on_hover_text(text);
        });
        pair(ui, loc("Release samples"), |ui| {
            let releases = found.map_or(0, |found| found.releases);
            ui.label(theme::digits(releases.to_string(), 11.0));
        });
        pair(ui, loc("Round-robin"), |ui| {
            for (label, mode) in [(loc("No repeat"), 2), (loc("Rnd"), 1), (loc("Seq"), 0)] {
                ui.selectable_value(&mut options.round_robin, mode, label);
            }
        });
        if options != self.options {
            self.options = options;
            self.map();
        }
    }

    fn show_instrument(&self, ui: &mut Ui, height: f32) {
        let tr = Translation::shared(ui.ctx());
        let Some(found) = self.instruments().get(self.selected) else {
            ui.label(theme::secondary(loc("nothing to map")));
            return;
        };
        let zones: Vec<_> = found
            .files
            .iter()
            .filter(|file| file.plays() && !file.release)
            .map(|file| (zone(file), tint(file)))
            .collect();
        ui.horizontal(|ui| {
            ui.label(theme::strong(&found.stem, 12.0));
            let [low, high] = found.keys.map(multisample_note_name);
            let zones = tr.count("{0} zones", "{0} zone", found.samples().len());
            ui.label(theme::secondary(format!("{low} – {high} · {zones}")).size(11.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (label, color) in [
                    (loc("low confidence"), theme::WARNING),
                    (loc("next to gap"), theme::DANGER),
                    (loc("stretched"), theme::MUTED),
                ] {
                    ui.label(RichText::new(label).size(10.0).color(theme::color(color)));
                }
            });
        });
        let map = vec2(ui.available_width(), (height * 0.36).clamp(90.0, 150.0));
        show_mosaic_mapping(ui, map, &zones, found.gaps.clone());
        ui.horizontal_wrapped(|ui| {
            for (text, color) in notices(&tr, found) {
                ui.label(RichText::new(text).size(11.0).color(theme::color(color)));
            }
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        table_row(
            ui,
            &COLUMNS.map(|(name, _)| (name.to_owned(), theme::SUBTLE)),
            false,
        );
        ui.separator();
        ScrollArea::vertical()
            .id_salt("multisample-files")
            .auto_shrink([false, false])
            .show_rows(ui, ROW, found.files.len(), |ui, rows| {
                for file in &found.files[rows] {
                    table_row(ui, &cells(&tr, file), file.duplicate);
                }
            });
    }

    fn show_footer(&mut self, ui: &mut Ui, destination: &str) -> Outcome {
        let tr = Translation::shared(ui.ctx());
        let mut outcome = Outcome::Open;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ready = matches!(self.phase, Phase::Mapped);
            let presets = self.chosen().count();
            let create = if presets == 1 {
                loc("Create 1 preset").to_owned()
            } else {
                tr.format("Create {0} presets", &[&presets.to_string()])
            };
            let create = theme::primary_button(create);
            if ui.add_enabled(ready && presets > 0, create).clicked() {
                outcome = Outcome::Create;
            }
            if ui.add(theme::quiet_button(loc("Cancel"))).clicked() {
                outcome = self.cancel();
            }
            ui.with_layout(
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| match &self.phase {
                    Phase::Creating(job) => {
                        let (done, total) = job.progress.counts();
                        let part = done as f32 / total.max(1) as f32;
                        ui.add(egui::ProgressBar::new(part).desired_width(220.0));
                        ui.label(theme::secondary(loc(
                            "Saving the presets and loading the samples…",
                        )));
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    Phase::Failed(error) if self.sheet.is_some() => {
                        ui.colored_label(theme::color(theme::WARNING), error);
                    }
                    _ => {
                        let where_to = tr.format(
                            "Presets will appear in Nota Mosaic → Packs → {0}",
                            &[&self.folder],
                        );
                        ui.label(theme::secondary(format!("{where_to}. {destination}")));
                    }
                },
            );
        });
        outcome
    }
}

fn count(number: usize, thing: &str) -> String {
    format!("{number} {thing}{}", if number == 1 { "" } else { "s" })
}

fn bytes(bytes: u64) -> String {
    match bytes as f64 {
        size if size >= 1e9 => format!("{:.1} GB", size / 1e9),
        size if size >= 1e6 => format!("{:.1} MB", size / 1e6),
        size => format!("{:.0} KB", (size / 1e3).ceil()),
    }
}

fn heading(ui: &mut Ui, title: &str, note: &str) {
    ui.horizontal(|ui| {
        ui.label(theme::strong(title, 11.0));
        ui.label(theme::secondary(note).size(10.0));
    });
}

fn pair(ui: &mut Ui, name: &str, value: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(theme::secondary(name).size(11.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), value);
    });
}

/// One line of text that ends with an ellipsis where it does not fit.
fn line(ui: &mut Ui, rect: egui::Rect, text: RichText) {
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout))
        .add(egui::Label::new(text).truncate().selectable(false));
}

fn instrument_row(ui: &mut Ui, found: &SheetInstrument, selected: bool) -> egui::Response {
    let layers = match found.layers.as_slice() {
        layers @ ([] | [_]) => count(layers.len(), "layer"),
        layers => {
            let names: Vec<_> = layers.iter().map(|(name, _)| name.as_str()).collect();
            names.join("/")
        }
    };
    let mut facts = format!(
        "{} · {} · {layers}",
        count(found.files.len(), "file"),
        count(found.roots, "root")
    );
    if found.round_robin > 1 {
        facts.push_str(&format!(" · rr {}", found.round_robin));
    }
    let (rect, row) =
        ui.allocate_exact_size(vec2(ui.available_width(), INSTRUMENT), egui::Sense::click());
    row.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            format!("{}, {facts}", found.stem),
        )
    });
    if selected || row.hovered() || row.has_focus() {
        let look = ui.style().interact_selectable(&row, selected);
        ui.painter().rect(
            rect.shrink(1.0),
            look.corner_radius,
            look.weak_bg_fill,
            look.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    let confidence = if found.confidence >= 85 {
        theme::INK
    } else {
        theme::WARNING
    };
    let ink = if selected { theme::AMBER } else { theme::INK };
    let inner = rect.shrink2(vec2(6.0, 2.0));
    let (text, percent) = inner.split_left_right_at_x(inner.right() - 34.0);
    let (name, sub) = text.split_top_bottom_at_fraction(0.5);
    line(
        ui,
        name,
        RichText::new(&found.stem)
            .size(11.0)
            .color(theme::color(ink)),
    );
    line(ui, sub, theme::secondary(facts).size(10.0));
    line(
        ui,
        percent,
        theme::digits(format!("{}%", found.confidence), 11.0).color(theme::color(confidence)),
    );
    row
}

fn zone(file: &SheetFile) -> MosaicZoneLayout {
    MosaicZoneLayout {
        file: file.source,
        loop_mode: 0,
        crossfade: 0.0,
        keys: file.keys,
        velocities: file.velocities,
        velocity_fade_in: 0,
        root: file.note.unwrap_or(60),
        tune_cents: 0.0,
        gain_db: 0.0,
        pan: 0.0,
        group: 0,
        release: file.release,
        step: usize::from(file.round_robin),
        exclusive_group: 0,
        off_by: 0,
        named_root: None,
    }
}

fn tint(file: &SheetFile) -> Color32 {
    if file.near_gap {
        theme::DANGER
    } else if file.confidence < 80 {
        theme::WARNING
    } else if file.stretched {
        theme::MUTED
    } else {
        theme::LINE
    }
}

/// What needs a look before the preset is made.
fn notices(tr: &Translation, found: &SheetInstrument) -> Vec<(String, Color32)> {
    let mut notices: Vec<_> = found
        .gaps
        .iter()
        .map(|key| {
            let key = multisample_note_name(*key);
            (
                tr.format("Gap at {0} — neighbours stretched", &[&key]),
                theme::DANGER,
            )
        })
        .collect();
    let files = |wanted: fn(&SheetFile) -> bool| found.files.iter().filter(|f| wanted(f)).count();
    let duplicates = files(|file| file.duplicate);
    if duplicates > 0 {
        notices.push((
            tr.count("{0} duplicates", "{0} duplicate", duplicates),
            theme::DANGER,
        ));
    }
    let heard = files(|file| file.origin == NoteOrigin::Analysis);
    if heard > 0 {
        notices.push((
            tr.count(
                "{0} notes from sample analysis",
                "{0} note from sample analysis",
                heard,
            ),
            theme::WARNING,
        ));
    }
    let silent = files(|file| file.note.is_none());
    if silent > 0 {
        notices.push((
            tr.format("{0} without a note — left out", &[&silent.to_string()]),
            theme::SUBTLE,
        ));
    }
    notices
}

const COLUMNS: [(&str, f32); 7] = [
    ("FILE", 0.0),
    ("NOTE", 96.0),
    ("LAYER", 54.0),
    ("RR", 28.0),
    ("RELEASE", 54.0),
    ("CONF", 38.0),
    ("", 62.0),
];

fn cells(tr: &Translation, file: &SheetFile) -> [(String, Color32); 7] {
    let dash = || "—".to_owned();
    let note = file.note.map_or_else(dash, |note| {
        let name = multisample_note_name(note);
        match file.origin {
            NoteOrigin::Analysis => tr.format("{0} · analysis", &[&name]),
            _ if file.named.is_some_and(|named| named != note) => {
                format!("{} → {name}", multisample_note_name(file.named.unwrap()))
            }
            NoteOrigin::Number => tr.format("{0} · MIDI", &[&name]),
            NoteOrigin::Name | NoteOrigin::None => name,
        }
    });
    let layer = if file.release || file.layer.is_empty() {
        dash()
    } else {
        file.layer.clone()
    };
    let number = |number: u8| {
        if number > 0 {
            number.to_string()
        } else {
            dash()
        }
    };
    let (action, urgent) = if file.duplicate {
        ("duplicate", theme::DANGER)
    } else if file.note.is_none() {
        ("skipped", theme::AMBER)
    } else if file.layer_guessed {
        ("layer?", theme::AMBER)
    } else {
        ("", theme::AMBER)
    };
    let ink = if file.plays() {
        theme::INK
    } else {
        theme::SUBTLE
    };
    let confidence = if (1..80).contains(&file.confidence) {
        theme::WARNING
    } else {
        ink
    };
    [
        (file.name.clone(), ink),
        (note, ink),
        (layer, ink),
        (number(file.round_robin), ink),
        (if file.release { "rel".into() } else { dash() }, ink),
        (number(file.confidence), confidence),
        (action.into(), urgent),
    ]
}

fn table_row(ui: &mut Ui, cells: &[(String, Color32); 7], strike: bool) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), egui::Sense::hover());
    let mut right = row.right();
    // The file name takes what the other columns leave.
    for (index, ((text, color), (_, width))) in cells.iter().zip(COLUMNS).enumerate().rev() {
        let left = if index == 0 {
            row.left()
        } else {
            right - width
        };
        let mut cell = theme::digits(text, 11.0).color(theme::color(*color));
        if strike && index == 0 {
            cell = cell.strikethrough();
        }
        let rect = egui::Rect::from_min_max(
            egui::pos2(left, row.top()),
            egui::pos2(right - 6.0, row.bottom()),
        );
        line(ui, rect, cell);
        right = left;
    }
}

impl Desktop {
    /// Shows the window. Returns whether it is open.
    pub(crate) fn multisample_window(&mut self, ctx: &Context) -> bool {
        let request = Request::take(ctx);
        let Some(workspace) = &self.workspace else {
            self.multisample.0 = None;
            return false;
        };
        let session = &workspace.session;
        if let Some(request) = request
            && self.multisample.0.is_none()
            && request.stamp.generation == session.stamp().generation
            && !self.recording.busy()
        {
            let mut approved = Vec::new();
            let mut allowed = true;
            if request.from_library {
                approved = self.browser.approved_folders();
                allowed = !approved.is_empty()
                    && request
                        .inputs
                        .iter()
                        .all(|input| self.browser.in_approved_folder(input));
            }
            if allowed {
                self.browser.stop_sample_player();
                self.multisample.0 = Some(Window::new(ctx, request, approved));
            }
        }
        let Some(window) = &mut self.multisample.0 else {
            return false;
        };
        if window.request.stamp.generation != session.stamp().generation {
            self.multisample.0 = None;
            return false;
        }
        let track = window.request.card.and_then(|card| card.track(session));
        let mut outcome = window.poll();
        if matches!(outcome, Outcome::Open) {
            let tr = Translation::shared(ctx);
            let destination = track
                .and_then(|track| session.track_index(track))
                .map_or_else(
                    || loc("The first one opens on a new track.").to_owned(),
                    |index| {
                        let name = &session.document().manifest()["tracks"][index]["name"];
                        tr.format(
                            "The first one replaces the program on {0}.",
                            &[name.as_str().unwrap_or("its track")],
                        )
                    },
                );
            outcome = window.show(ctx, &destination);
        }
        match outcome {
            Outcome::Open => {}
            Outcome::Close => self.multisample.0 = None,
            Outcome::Create => {
                let presets = self.browser.preset_storage();
                let samples = self.browser.sample_pack_folder().cloned();
                window.create(ctx, presets, samples, session, track);
                ctx.request_repaint();
            }
            Outcome::Sfz(path) => {
                let request = &window.request;
                if let Some(target) = request.card.and_then(|card| card.sfz(session)) {
                    let library = request.from_library;
                    let stamp = session.stamp();
                    self.mosaic_import.place_local(stamp, path, library, target);
                }
                self.multisample.0 = None;
                ctx.request_repaint();
            }
            Outcome::Created(created) => {
                self.multisample.0 = None;
                self.browser.rescan_packs();
                self.place_multisample(ctx, *created, track);
            }
        }
        self.multisample.0.is_some()
    }

    /// The first preset lands on the Mosaic it was dropped on, or on a new track.
    fn place_multisample(&mut self, ctx: &Context, created: Created, track: Option<TrackId>) {
        ctx.request_repaint();
        let Created {
            count: presets,
            name,
            preset,
            preview,
        } = created;
        let made = if presets == 1 {
            format!("Created the preset {name}")
        } else {
            format!("Created {presets} presets")
        };
        let preset = match preset {
            Ok(preset) if !self.device_editing_blocked() => preset,
            Ok(_) => return self.status(format!("{made}. It was not loaded.")),
            Err(error) => return self.status(format!("{made}. It was not loaded: {error}")),
        };
        let committed = if let Some((preview, affected)) = preview
            && let Some(workspace) = &mut self.workspace
            && workspace.session.commit_preview(preview).is_ok()
        {
            self.revision_changed(ctx);
            if let Some(workspace) = &mut self.workspace {
                workspace.arrangement.select(affected);
            }
            true
        } else {
            self.load_multisample(ctx, preset, track)
        };
        if committed {
            self.status(if presets == 1 {
                format!("{made}.")
            } else {
                format!("{made}, loaded {name}.")
            });
        }
    }

    fn load_multisample(
        &mut self,
        ctx: &Context,
        preset: PreparedFactoryMosaicPreset,
        track: Option<TrackId>,
    ) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let stamp = workspace.session.stamp();
        let Some(track) = track else {
            let target = Target::NewTrack {
                beat: 0.0,
                after: None,
            };
            self.browser_device_drop(ctx, Source::SoundFont(preset).on(stamp, target), false);
            let workspace = self.workspace.as_ref();
            return workspace.is_some_and(|workspace| workspace.session.stamp() != stamp);
        };
        let load = Command::LoadFactoryMosaicPreset {
            track,
            chain: None,
            preset,
        };
        if !self.edit_device_commands(ctx, Some(stamp), &[load], true) {
            return false;
        }
        if let Some(workspace) = &mut self.workspace {
            workspace.arrangement.select(track);
        }
        true
    }
}
