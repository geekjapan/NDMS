// SPDX-License-Identifier: AGPL-3.0-only
// Progress and cancellation follow Nota's MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::{Translation, loc};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
    mpsc,
};
use std::task::{Context, Poll, Wake, Waker};

use ndms_mcp::{MAX_MULTISAMPLE_SOURCES, MultisampleSource, ScriptMultisampleCatalog};
use ndms_session::PreparedFactoryMosaicPreset;
use serde_json::json;

use super::{sounds::Sound, *};

mod picker;
use crate::browser::kit_samples::{self, Sound as KitSound};
use picker::{Choice, Picker};

type Prepared = (PreparedFactoryMosaicPreset, String);

enum Update {
    Picker(Arc<Picker>),
    Read(usize, u64),
    Remaining(usize),
    Finished(Result<Prepared, String>),
}

struct Job {
    cancel: Arc<AtomicBool>,
    updates: mpsc::Receiver<Update>,
    total: usize,
    done: usize,
    bytes: u64,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

struct Repaint(egui::Context);

impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

async fn choose() -> Option<Vec<PathBuf>> {
    let files = crate::chooser::AsyncFileDialog::new()
        .set_title("Choose samples, SF2, or SFZ with its samples")
        .add_filter(
            "Mosaic",
            &["wav", "aif", "aiff", "flac", "mp3", "sf2", "sfz", "inc"],
        )
        .pick_files()
        .await?;
    Some(files.iter().map(|file| file.path().to_owned()).collect())
}

async fn locate() -> Option<Vec<PathBuf>> {
    let files = crate::chooser::AsyncFileDialog::new()
        .set_title("Choose a SoundFont or select several to match by name")
        .add_filter("SoundFont", &["sf2"])
        .pick_files()
        .await?;
    Some(files.iter().map(|file| file.path().to_owned()).collect())
}

async fn locate_folder() -> Option<Vec<PathBuf>> {
    let folder = crate::chooser::AsyncFileDialog::new()
        .set_title(loc("Locate the samples"))
        .pick_folder()
        .await?;
    Some(vec![folder.path().to_owned()])
}

#[derive(Clone)]
enum Relink {
    SoundFont(Arc<MosaicLayout>),
    Folder(Arc<MosaicLayout>),
}

enum Phase {
    Choosing(Pin<Box<dyn Future<Output = Option<Vec<PathBuf>>> + Send>>),
    Reading(Job),
    Ready(Prepared),
    Failed(String),
}

pub(super) struct Import<T = Target> {
    key: (Stamp, T),
    phase: Phase,
    relink: Option<Relink>,
    picker: Option<Arc<Picker>>,
    choice: Choice,
    /// A factory sound loads as soon as it is ready, without a review.
    immediate: bool,
}

impl<T> Import<T> {
    pub(super) fn choosing(
        key: (Stamp, T),
        dialog: impl Future<Output = Option<Vec<PathBuf>>> + Send + 'static,
    ) -> Self {
        Self {
            key,
            phase: Phase::Choosing(Box::pin(dialog)),
            relink: None,
            picker: None,
            choice: Choice::Default,
            immediate: false,
        }
    }

    /// One factory sound across the whole keyboard (MosaicInstrumentCard.cs:1288-1295).
    fn kit_sound(ctx: &egui::Context, key: (Stamp, T), sound: KitSound) -> Self {
        let phase = Self::work(ctx, 1, move |cancelled, _| {
            let sample = sound.prepare()?;
            if cancelled() {
                return Err("Import cancelled".into());
            }
            let name = sound.file_stem();
            let mut program = String::from("mosaic 1\nname ");
            for byte in name.bytes() {
                if byte.is_ascii_alphanumeric() {
                    program.push(byte.into());
                } else {
                    program.push_str(&format!("%{byte:02X}"));
                }
            }
            program.push_str(
                "\nsource sample\nfile bundleSample:0\ngroup name=Sample\nzone f=0 g=0 root=60\n",
            );
            PreparedFactoryMosaicPreset::from_import(program, vec![sample], Vec::new())
                .map(|preset| (preset, name))
                .map_err(|error| error.to_string())
        });
        Self {
            key,
            phase,
            relink: None,
            picker: None,
            choice: Choice::Default,
            immediate: true,
        }
    }

    /// Loads a sound of the card's list. It replaces the program without asking.
    pub(super) fn sound(ctx: &egui::Context, key: (Stamp, T), sound: Sound) -> Self {
        let choice = Choice::Sound(sound);
        Self {
            key,
            phase: Self::start(ctx, Vec::new(), None, choice.clone()),
            relink: None,
            picker: None,
            choice,
            immediate: false,
        }
    }

    pub(super) fn relink_soundfont(key: (Stamp, T), layout: Arc<MosaicLayout>) -> Self {
        Self {
            relink: Some(Relink::SoundFont(layout)),
            ..Self::choosing(key, locate())
        }
    }

    pub(super) fn relink_folder(key: (Stamp, T), layout: Arc<MosaicLayout>) -> Self {
        Self {
            relink: Some(Relink::Folder(layout)),
            ..Self::choosing(key, locate_folder())
        }
    }

    fn start(
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        relink: Option<Relink>,
        choice: Choice,
    ) -> Phase {
        let total = if relink.is_some() { 1 } else { paths.len() };
        Self::work(ctx, total, move |cancelled, update| match relink {
            Some(Relink::SoundFont(layout)) => prepare_relink(layout, &paths, cancelled),
            Some(Relink::Folder(layout)) => match paths.first() {
                Some(dir) => prepare_relink_folder(layout, dir, cancelled),
                None => Err("Choose a folder.".into()),
            },
            None => prepare(&paths, choice, cancelled, update),
        })
    }

    fn work(
        ctx: &egui::Context,
        total: usize,
        prepare: impl FnOnce(&dyn Fn() -> bool, &mut dyn FnMut(Update)) -> Result<Prepared, String>
        + Send
        + 'static,
    ) -> Phase {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let ctx = ctx.clone();
        let (sender, updates) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("ndms-mosaic-import".into())
            .spawn(move || {
                let result = prepare(&|| cancelled.load(Relaxed), &mut |update| {
                    let _ = sender.send(update);
                    ctx.request_repaint();
                });
                let _ = sender.send(Update::Finished(result));
                ctx.request_repaint();
            });
        match started {
            Ok(_) => Phase::Reading(Job {
                cancel,
                updates,
                total,
                done: 0,
                bytes: 0,
            }),
            Err(error) => Phase::Failed(error.to_string()),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) -> bool {
        if let Phase::Choosing(dialog) = &mut self.phase {
            let waker = Waker::from(Arc::new(Repaint(ctx.clone())));
            if let Poll::Ready(paths) = dialog.as_mut().poll(&mut Context::from_waker(&waker)) {
                let Some(paths) = paths.filter(|p| !p.is_empty()) else {
                    return false;
                };
                self.phase = Self::start(ctx, paths, self.relink.clone(), self.choice.clone());
            }
        }
        if let Phase::Reading(job) = &mut self.phase {
            loop {
                match job.updates.try_recv() {
                    Ok(Update::Picker(picker)) => self.picker = Some(picker),
                    Ok(Update::Read(done, bytes)) => {
                        job.total = job.total.max(done);
                        job.done = done;
                        job.bytes = bytes;
                    }
                    Ok(Update::Remaining(count)) => job.total = job.done + count,
                    Ok(Update::Finished(result)) => {
                        self.phase = match result {
                            Ok(prepared) => Phase::Ready(prepared),
                            Err(error) => Phase::Failed(error),
                        };
                        return true;
                    }
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.phase = Phase::Failed("Mosaic import stopped".into());
                        return true;
                    }
                }
            }
        }
        true
    }
}

fn replace(target: Target, preset: PreparedFactoryMosaicPreset) -> Command {
    match target {
        Target::Track { track, .. } => Command::LoadFactoryMosaicPreset {
            track,
            chain: None,
            preset,
        },
        Target::Rack {
            rack,
            chain,
            outer_chain,
        } => rack_command(
            rack,
            outer_chain,
            RackEdit::LoadMosaicPreset { chain, preset },
        ),
    }
}

/// Loads one sample across the keyboard, or opens the Create multisample window for a folder or
/// several samples. Returns the import of a sample.
fn drop_samples(ui: &Ui, rect: Rect, key: (Stamp, Target)) -> Option<Import> {
    use crate::browser::{BrowserAudio, device_drop, mosaic::Folder};
    use crate::multisample::{Card, Request, is_audio};

    if !ui.is_enabled() {
        return None;
    }
    let mut from_library = true;
    let paths = if ui.rect_contains_pointer(rect)
        && let Some(path) = egui::DragAndDrop::payload::<BrowserAudio>(ui.ctx())
            .map(|audio| audio.0.clone())
            .filter(|path| is_audio(path))
            .or_else(|| {
                egui::DragAndDrop::payload::<Folder>(ui.ctx()).map(|folder| folder.0.clone())
            }) {
        device_drop::highlight(ui, rect, None);
        if !ui.input(|i| i.pointer.button_released(PointerButton::Primary)) {
            return None;
        }
        egui::DragAndDrop::clear_payload(ui.ctx());
        vec![path]
    } else {
        let wanted = |file: &egui::DroppedFile| {
            let path = file.path.as_deref();
            path.is_some_and(|path| is_audio(path) || path.is_dir())
        };
        if !ui.input(|i| i.raw.dropped_files.iter().any(wanted)) {
            return None;
        }
        let point = crate::midi_drop::external_drop_position(ui)?;
        if !ui.clip_rect().intersect(rect).contains(point)
            || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
        {
            return None;
        }
        from_library = false;
        ui.input_mut(|i| {
            let files = i.raw.dropped_files.extract_if(.., |file| wanted(file));
            files.filter_map(|file| file.path).collect()
        })
    };
    if let [path] = paths.as_slice()
        && is_audio(path)
        && path.is_file()
    {
        return Some(Import {
            choice: Choice::Single,
            ..Import::choosing(key, async move { Some(paths) })
        });
    }
    Request {
        stamp: key.0,
        inputs: paths,
        card: Some(match key.1 {
            Target::Track { track, .. } => Card::Track(track),
            Target::Rack {
                rack,
                outer_chain,
                chain,
            } => Card::Chain {
                rack,
                outer_chain,
                chain,
            },
        }),
        from_library,
    }
    .queue(ui.ctx());
    None
}

pub(super) fn drop_on(ui: &Ui, rect: Rect, key: (Stamp, Target)) -> Option<Import> {
    use crate::browser::mosaic;
    if ui.is_enabled()
        && ui.rect_contains_pointer(rect)
        && egui::DragAndDrop::has_payload_of_type::<kit_samples::Drag>(ui.ctx())
    {
        ui.painter().rect_stroke(
            rect,
            2.0,
            egui::Stroke::new(1.5, theme::color(theme::AMBER)),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(drag) = kit_samples::Drag::take(ui, rect) {
        return (drag.stamp == key.0).then(|| Import::kit_sound(ui.ctx(), key, drag.sound));
    }
    if let Some(source) = mosaic::Instrument::drop_on(ui, rect, key.0) {
        return Some(Import {
            choice: Choice::library(&source.path),
            ..Import::choosing(key, async move { Some(vec![source.path]) })
        });
    }
    if !ui.is_enabled()
        || !ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .any(|f| f.path.as_deref().is_some_and(mosaic::supported))
        })
    {
        return drop_samples(ui, rect, key);
    }
    let point = crate::midi_drop::external_drop_position(ui)?;
    if !ui.clip_rect().intersect(rect).contains(point)
        || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
    {
        return None;
    }
    let files = ui.input_mut(|i| {
        i.raw
            .dropped_files
            .extract_if(.., |f| {
                f.path.as_deref().is_some_and(|p| {
                    mosaic::supported(p)
                        || ["wav", "flac", "mp3", "inc"]
                            .iter()
                            .any(|kind| extension(p, kind))
                })
            })
            .filter_map(|f| f.path)
            .collect()
    });
    Some(Import::choosing(key, async move { Some(files) }))
}

pub(super) fn show(
    ui: &mut Ui,
    active: &mut Option<Import>,
    key: (Stamp, Target),
    layout: &Arc<MosaicLayout>,
    commands: &mut Vec<Command>,
) {
    if active.as_ref().is_some_and(|import| import.key.0 != key.0) {
        *active = None;
    }
    let Some(import) = active.as_mut().filter(|i| i.key == key) else {
        if let Some(info) = &layout.import {
            ui.add(egui::Label::new(format!("Mosaic · {}", info.file)).truncate());
            let cached = info
                .catalog
                .and_then(|id| Picker::recall(ui.ctx(), key.0.generation, id));
            if let Some(picker) = cached {
                if let Some(choice) = picker.show(ui, None) {
                    *active = Some(Import {
                        key,
                        phase: Import::<Target>::start(
                            ui.ctx(),
                            picker.paths.clone(),
                            None,
                            choice.clone(),
                        ),
                        picker: Some(picker),
                        relink: None,
                        choice,
                        immediate: false,
                    });
                    ui.ctx().request_repaint();
                    return;
                }
            } else {
                if !info.label.is_empty() {
                    ui.add(egui::Label::new(&info.label).truncate())
                        .on_hover_text(&info.label);
                }
                if ui
                    .button("Reimport…")
                    .on_hover_text(loc(
                        "Choose the source files again to restore the preset or articulation list.",
                    ))
                    .clicked()
                {
                    *active = Some(Import {
                        choice: match (info.preset_index, info.preset_address) {
                            (index, Some(address)) => Choice::Restore(index, address),
                            (Some(index), None) => Choice::Preset(index),
                            _ if extension(Path::new(&info.file), "sf2") => Choice::Default,
                            _ => Choice::Articulation(
                                info.controllers.clone(),
                                picker::Scope::SelectedFiles,
                            ),
                        },
                        ..Import::choosing(key, choose())
                    });
                    ui.ctx().request_repaint();
                }
            }
            let tr = Translation::shared(ui.ctx());
            if let Some(imported) = info.imported {
                let base = tr.count("Imported {0} zones", "Imported {0} zone", imported);
                let summary = if info.ignored.is_empty() {
                    base
                } else {
                    tr.format(
                        "{0}; ignored: {1}",
                        &[&base, &picker::ignored(&info.ignored)],
                    )
                };
                ui.add(egui::Label::new(egui::RichText::new(&summary).small()).truncate())
                    .on_hover_text(summary);
            }
            if info.regions.is_some() || !info.ignored.is_empty() {
                let sf2 = layout.source_kind == "sf2";
                ui.collapsing(loc("Report"), |ui| {
                    let row = |ui: &mut Ui, label: &str, value: String| {
                        ui.horizontal(|ui| {
                            ui.small(label);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| ui.small(value),
                            );
                        });
                    };
                    if let Some(n) = info.regions {
                        row(ui, loc("Regions"), n.to_string());
                    }
                    if let Some(n) = info.imported {
                        row(ui, loc("Imported"), n.to_string());
                    }
                    if let Some(n) = info.groups {
                        row(ui, loc("Groups"), n.to_string());
                    }
                    if !sf2 {
                        if let Some(n) = info.includes {
                            row(ui, loc("#include"), n.to_string());
                        }
                        let cc = if info.controllers.is_empty() {
                            "—".to_owned()
                        } else {
                            tr.format("{0} · via set_cc", &[&info.controllers.len().to_string()])
                        };
                        row(ui, loc("CC sets"), cc);
                        if let Some(n) = info.paths_fixed {
                            row(ui, loc("Paths ..\\ → /"), n.to_string());
                        }
                    }
                    if let Some(n) = info.missing.filter(|&n| n > 0) {
                        ui.horizontal(|ui| {
                            ui.colored_label(
                                theme::color(theme::WARNING),
                                egui::RichText::new(loc("Missing")).small(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.colored_label(
                                        theme::color(theme::WARNING),
                                        egui::RichText::new(n.to_string()).small(),
                                    )
                                },
                            );
                        });
                    }
                    ui.separator();
                    ui.small(loc("Ignored"));
                    if info.ignored.is_empty() {
                        ui.small(loc("nothing"));
                    } else {
                        for (family, count) in &info.ignored {
                            row(ui, family, count.to_string());
                        }
                    }
                });
            }
        }
        if layout.missing_on_import > 0 {
            ui.colored_label(
                theme::color(theme::WARNING),
                format!("Missing on import · {}", layout.missing_on_import),
            )
            .on_hover_text(loc("Zones left out because their sample could not be read"));
        }
        if let Some(name) = layout.soundfont_name() {
            let source = if layout.soundfont_copied() {
                "WAV copy"
            } else {
                "External SF2"
            };
            ui.add(egui::Label::new(format!("{source} · {name}")).truncate())
                .on_hover_text(name);
            if ui
                .button("Locate SF2…")
                .on_hover_text(loc(
                    "Keep the zone map. Choose one SF2 or select several to match by name.",
                ))
                .clicked()
            {
                *active = Some(Import::relink_soundfont(key, layout.clone()));
                ui.ctx().request_repaint();
            }
        }
        if ui
            .button("Load files…")
            .on_hover_text(loc(
                "Choose samples, an SF2, or an SFZ together with its samples.",
            ))
            .clicked()
        {
            *active = Some(Import::choosing(key, choose()));
            ui.ctx().request_repaint();
        }
        return;
    };
    // A sound of the list or a dropped kit sample loads at once, and so does one sample into
    // a Mosaic that holds nothing (MosaicInstrumentCard.cs:1288).
    let direct = import.immediate
        || match &import.choice {
            Choice::Sound(_) => true,
            Choice::Single => layout.zones.is_empty(),
            _ => matches!(import.relink, Some(Relink::Folder(_))),
        };
    if direct
        && import.poll(ui.ctx())
        && let Phase::Ready((preset, _)) = &import.phase
    {
        commands.push(replace(key.1, preset.clone()));
        if let Choice::Sound(sound) = &import.choice {
            commands.extend(sound.settings(key.1));
        }
        *active = None;
        return;
    }
    if import.review(ui, "Replace program", |preset| {
        commands.push(replace(key.1, preset))
    }) {
        *active = None;
    }
}

impl<T> Import<T> {
    fn review(
        &mut self,
        ui: &mut Ui,
        confirm: &str,
        apply: impl FnOnce(PreparedFactoryMosaicPreset),
    ) -> bool {
        if !self.poll(ui.ctx()) {
            ui.ctx().request_repaint();
            return true;
        }
        if let Some(picker) = &self.picker {
            let pending = matches!(self.phase, Phase::Reading(_)).then_some(&self.choice);
            if let Some(choice) = picker.show(ui, pending) {
                self.choice = choice.clone();
                self.phase = Self::start(ui.ctx(), picker.paths.clone(), None, choice);
                ui.ctx().request_repaint();
            } else if matches!(self.phase, Phase::Failed(_) | Phase::Ready(_))
                && let Some(paths) = picker.add_dependencies(ui)
            {
                self.phase = Self::start(ui.ctx(), paths, None, picker.choice());
                ui.ctx().request_repaint();
            }
        }
        match &self.phase {
            Phase::Choosing(_) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(loc("Choosing files…"));
                    ui.button(loc("Cancel")).clicked()
                })
                .inner
            }
            Phase::Reading(job) => {
                let fraction = job.done as f32 / job.total.max(1) as f32;
                ui.add(egui::ProgressBar::new(fraction).show_percentage());
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(if job.done == job.total {
                        "Mapping samples…".to_owned()
                    } else {
                        format!(
                            "Reading {} / {} files · {:.1} MiB",
                            job.done,
                            job.total,
                            job.bytes as f64 / 1048576.0
                        )
                    });
                    ui.button(loc("Cancel")).clicked()
                })
                .inner
            }
            Phase::Ready((preset, summary)) => {
                ui.add(egui::ProgressBar::new(1.0).show_percentage());
                let confirm = if self.relink.is_some() {
                    ui.add(egui::Label::new(summary).truncate())
                        .on_hover_text(summary);
                    ui.label("Keep zones and save the SF2 path and WAV copies in this project.");
                    "Relink & copy"
                } else {
                    ui.label(summary);
                    confirm
                };
                ui.horizontal_wrapped(|ui| {
                    if ui.button(confirm).clicked() {
                        if let Some(picker) = &self.picker {
                            picker.remember(ui.ctx(), self.key.0.generation);
                        }
                        apply(preset.clone());
                        true
                    } else {
                        ui.button(loc("Cancel")).clicked()
                    }
                })
                .inner
            }
            Phase::Failed(error) => {
                ui.colored_label(theme::color(theme::WARNING), error);
                ui.button(loc("Dismiss")).clicked()
            }
        }
    }
}

pub(crate) struct FileImport(Import<()>);

impl FileImport {
    pub(crate) fn new(stamp: Stamp, path: PathBuf, library: bool) -> Self {
        let choice = if library {
            Choice::library(&path)
        } else {
            Choice::Default
        };
        Self(Import {
            choice,
            ..Import::choosing((stamp, ()), async move { Some(vec![path]) })
        })
    }

    pub(crate) fn preview(
        path: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<ndms_project::ProjectDocument, String> {
        let (preset, _) = prepare(&[path.into()], Choice::library(path), &cancelled, |_| {})?;
        if cancelled() {
            return Err("Mosaic preview cancelled.".into());
        }
        let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
        let track = add_track(&mut session, preset)?;
        let zones = session
            .mosaic_zone_layout(track)
            .map_err(|e| e.to_string())?;
        let zone = zones
            .iter()
            .filter(|z| !z.release)
            .min_by_key(|z| z.root.abs_diff(60))
            .ok_or("No playable attack zone.")?;
        let pitch = zone.root.clamp(zone.keys[0], zone.keys[1]);
        let velocity = 96u8.clamp(zone.velocities[0], zone.velocities[1]).max(1);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"][0]["midiClips"] = json!([{"startBeat":0,"lengthBeats":2,"notes":[{
            "pitch":pitch,"start":0,"length":1.5,"velocity":f64::from(velocity)/127.
        }]}]);
        session
            .document()
            .with_manifest(manifest)
            .map_err(|e| e.to_string())
    }

    /// The program for a file that already has a destination, or why it won't load.
    pub(crate) fn placed(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<Result<PreparedFactoryMosaicPreset, String>> {
        if !self.0.poll(ctx) {
            ctx.request_repaint();
        }
        match &self.0.phase {
            Phase::Ready((preset, _)) => {
                if let Some(picker) = &self.0.picker {
                    picker.remember(ctx, self.0.key.0.generation);
                }
                Some(Ok(preset.clone()))
            }
            Phase::Failed(error) => Some(Err(error.clone())),
            Phase::Choosing(_) | Phase::Reading(_) => None,
        }
    }

    pub(crate) fn review(
        &mut self,
        ui: &mut Ui,
        session: &mut ProjectSession,
        result: &mut Option<Result<TrackId, String>>,
    ) -> bool {
        if self.0.key.0 != session.stamp() {
            return true;
        }
        self.0.review(ui, "Add Mosaic track", |preset| {
            *result = Some(add_track(session, preset));
        })
    }
}

fn add_track(
    session: &mut ProjectSession,
    preset: PreparedFactoryMosaicPreset,
) -> Result<TrackId, String> {
    let reservation = session.reserve_track();
    let track = reservation.id();
    session
        .apply_manual(
            session.stamp(),
            &[
                Command::CreateReservedTrack {
                    reservation,
                    kind: ndms_session::TrackKind::Instrument,
                    name: "Mosaic".into(),
                },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Instrument,
                    builtin_kind: KIND,
                    index: 0,
                },
                Command::LoadFactoryMosaicPreset {
                    track,
                    chain: None,
                    preset,
                },
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(track)
}

fn prepare_relink(
    layout: Arc<MosaicLayout>,
    paths: &[PathBuf],
    cancelled: impl Fn() -> bool,
) -> Result<Prepared, String> {
    let name = layout.soundfont_name().ok_or("No linked SoundFont")?;
    let path = if let [path] = paths {
        path
    } else {
        let mut matches = paths.iter().filter(|path| {
            path.file_name()
                .is_some_and(|file| file.eq_ignore_ascii_case(name))
        });
        let path = matches
            .next()
            .ok_or_else(|| format!("Select {name} or choose one replacement SF2."))?;
        if matches.next().is_some() {
            return Err(format!("More than one match for {name}. Choose one SF2."));
        }
        path
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sf2"))
    {
        return Err("Choose a SoundFont (.sf2).".into());
    }
    let file = open(path).map_err(|e| e.to_string())?;
    let preset = PreparedFactoryMosaicPreset::relink_soundfont(layout, path, file, cancelled)
        .map_err(|error| error.to_string())?;
    Ok((
        preset,
        path.file_name().unwrap().to_string_lossy().into_owned(),
    ))
}

/// Finds every missing sample under a user-selected folder, by relative path tail first and
/// otherwise by case-insensitive file name (MosaicInstrumentCard.cs 454-478).
pub(super) fn prepare_relink_folder(
    layout: Arc<MosaicLayout>,
    dir: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<Prepared, String> {
    use std::collections::BTreeMap;

    const MAX_WALK_FILES: usize = 16_384;

    if !dir
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_dir())
    {
        return Err("Choose a sample folder.".into());
    }
    let mut by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(current) = stack.pop() {
        if cancelled() {
            return Err("Mosaic import cancelled".into());
        }
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                seen += 1;
                if seen > MAX_WALK_FILES {
                    break;
                }
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    by_name.entry(name.to_lowercase()).or_insert(path);
                }
            }
        }
        if seen > MAX_WALK_FILES {
            break;
        }
    }

    let safe_relative_file = |root: &Path, parts: &[&str]| -> Option<PathBuf> {
        let mut path = root.to_path_buf();
        for &part in parts {
            if part.is_empty()
                || part == "."
                || part == ".."
                || part.contains(['/', '\\', ':', '\0'])
            {
                return None;
            }
            path.push(part);
            let meta = path.symlink_metadata().ok()?;
            if meta.file_type().is_symlink() {
                return None;
            }
        }
        path.symlink_metadata()
            .ok()
            .is_some_and(|meta| meta.file_type().is_file())
            .then_some(path)
    };

    let mut samples = ndms_mcp::SfzSamples::default();
    let mut slots = Vec::with_capacity(layout.file_references.len());
    let mut next_slot = 0..;
    let mut found = 0usize;
    for (index, reference) in layout.file_references.iter().enumerate() {
        if cancelled() {
            return Err("Mosaic import cancelled".into());
        }
        if layout.file_slots.get(index).copied().flatten().is_some() {
            slots.push(None);
            continue;
        }
        let rel = match reference.find(':') {
            Some(at) if at >= 2 => &reference[at + 1..],
            _ => reference.as_str(),
        };
        let parts: Vec<&str> = rel
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .collect();
        let mut hit = None;
        for k in 0..parts.len() {
            if let Some(cand) = safe_relative_file(dir, &parts[k..]) {
                hit = Some(cand);
                break;
            }
        }
        if hit.is_none()
            && let Some(file_name) = parts.last()
        {
            hit = by_name.get(&file_name.to_lowercase()).cloned();
        }
        let staged = match hit {
            Some(path) => match open(&path) {
                Ok(file) => samples.add(file, &cancelled).map_err(str::to_owned)?,
                Err(_) => false,
            },
            None => false,
        };
        if staged {
            found += 1;
            slots.push(next_slot.next());
        } else {
            slots.push(None);
        }
    }
    if found == 0 {
        return Err("No matching samples were found in that folder.".into());
    }
    let total = layout.file_references.len();
    let preset = PreparedFactoryMosaicPreset::relink_folder(layout, slots, samples.into_files())
        .map_err(|error| error.to_string())?;
    Ok((preset, format!("Ready · {found} / {total} files")))
}

fn extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
}

fn prepare(
    paths: &[PathBuf],
    choice: Choice,
    cancelled: impl Fn() -> bool,
    mut update: impl FnMut(Update),
) -> Result<Prepared, String> {
    if let Choice::Sound(sound) = choice {
        return Ok((
            sound.prepare(cancelled)?,
            format!("Ready · {}", sound.label()),
        ));
    }
    let mut programs = paths
        .iter()
        .filter(|p| extension(p, "sfz") || extension(p, "sf2"));
    if let Some(source) = programs.next() {
        if programs.any(|p| !matches!(choice, Choice::Articulation(..)) || extension(p, "sf2")) {
            return Err("Choose one SFZ or SoundFont at a time.".into());
        }
        return picker::prepare(paths, source, choice, cancelled, update);
    }
    if let (Choice::Single, [path]) = (&choice, paths) {
        let preset = crate::multisample::prepare_single(path, cancelled)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Ok((preset, format!("Ready · {name}")));
    }
    if !matches!(choice, Choice::Default) {
        return Err("Choose the original SFZ or SoundFont.".into());
    }
    if paths.is_empty() || paths.len() > MAX_MULTISAMPLE_SOURCES {
        return Err(format!("Choose up to {MAX_MULTISAMPLE_SOURCES} samples."));
    }
    let mut sources = Vec::with_capacity(paths.len());
    let mut bytes = 0;
    let mut remaining = 32 * 1024 * 1024;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid sample name")?;
        let decoded = ndms_import::decode_preview(path, remaining, &cancelled)
            .map_err(|e| format!("{name} · {e}"))?;
        remaining = remaining
            .checked_sub(decoded.audio.frames.len())
            .ok_or("Too many sample frames")?;
        sources.push(MultisampleSource {
            name: name.into(),
            reference: format!("sample-{}", sources.len()),
            audio: Arc::new(decoded.audio),
            channels: decoded.metadata.channels,
        });
        bytes += path.metadata().map_err(|e| e.to_string())?.len();
        update(Update::Read(sources.len(), bytes));
    }
    let catalog = ScriptMultisampleCatalog::capture(&sources, None, &cancelled)?;
    let (preset, report, _) = catalog.prepare(
        json!({"folder":"published-samples", "dryRun":false}),
        &sources,
        cancelled,
    )?;
    let instruments = report["instruments"]
        .as_array()
        .ok_or("No mapped samples")?;
    let first = instruments.first().ok_or("No mapped samples")?;
    let name = first["name"].as_str().unwrap_or("Mosaic");
    let mut summary = format!("Ready · {name} · {} roots", first["roots"]);
    if instruments.len() > 1 {
        summary.push_str(" · Only the first instrument will be loaded");
    }
    Ok((preset, summary))
}

#[cfg(unix)]
pub(crate) use crate::mcp_host::mosaic_import::open_file as open;

#[cfg(windows)]
pub(crate) fn open(path: &Path) -> std::io::Result<File> {
    ndms_project::windows_files::open_source(path).map(|(file, _)| file)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn open(path: &Path) -> std::io::Result<File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_editor::tests::{test_context, text_position};
    use egui::{Event, Modifiers, RawInput};

    impl Import {
        pub(in crate::devices_editor::mosaic) fn delay_preset_for_test(
            &mut self,
            index: usize,
        ) -> impl FnOnce() + use<> {
            let (tx, updates) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            self.choice = Choice::Preset(index);
            self.phase = Phase::Reading(Job {
                cancel: cancel.clone(),
                updates,
                total: 1,
                done: 0,
                bytes: 0,
            });
            move || {
                assert!(cancel.load(Relaxed));
                assert!(
                    tx.send(Update::Finished(Err("Late result".into())))
                        .is_err()
                );
            }
        }

        pub(in crate::devices_editor::mosaic) fn select_for_test(&mut self, paths: Vec<PathBuf>) {
            let Phase::Choosing(dialog) = &mut self.phase else {
                panic!("expected a file chooser")
            };
            *dialog = Box::pin(async move { Some(paths) });
        }
    }

    #[test]
    fn moved_sfz_matches_only_unambiguous_selected_sample_paths() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let layers = dir.path().join("layers");
        fs::create_dir(&layers).unwrap();
        let sfz = dir.path().join("Moved.sfz");
        fs::write(&sfz, r"<region> sample=Layers\TONE.WAV key=60").unwrap();
        let wav = layers.join("tone.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 128],
        }
        .write_wav(&wav)
        .unwrap();
        let import = |paths: &[PathBuf]| prepare(paths, Choice::Default, || false, |_| {});
        assert!(import(std::slice::from_ref(&sfz)).is_err());
        import(&[sfz.clone(), wav.clone()]).unwrap();
        let other = layers.join("Tone.wav");
        assert!(import(&[sfz.clone(), wav.clone(), other.clone()]).is_err());
        fs::write(&sfz, "<region> sample=layers/tone.wav key=60").unwrap();
        import(&[sfz, wav, other]).unwrap();
    }

    /// Nota maps every file the user chose (MosaicCreateWindow.cs:140-151).
    #[test]
    fn a_full_keyboard_of_samples_maps_to_one_instrument() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let paths: Vec<_> = (21..109)
            .map(|note: usize| {
                let name = format!("Piano {}{}.wav", names[note % 12], note / 12 - 1);
                let path = dir.path().join(name);
                ndms_media::Audio {
                    sample_rate: 48_000,
                    frames: vec![[0.25; 2]; 128],
                }
                .write_wav(&path)
                .unwrap();
                path
            })
            .collect();
        let (_, summary) = prepare(&paths, Choice::Default, || false, |_| {}).unwrap();
        assert_eq!(summary, "Ready · piano · 88 roots");
    }

    #[test]
    fn pending_file_dialog_and_in_flight_read_can_be_cancelled_without_an_edit() {
        let session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":17}}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let key = (session.stamp(), Target::Track { track, device });
        let ctx = test_context();
        let draw = |active: &mut Option<Import>, events| {
            let mut commands = Vec::new();
            let panel = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(228.);
                        let layout = Arc::new(session.mosaic_layout(track).unwrap());
                        show(ui, active, key, &layout, &mut commands);
                    });
                },
            );
            assert!(commands.is_empty());
            panel
        };
        let mut active = Some(Import::choosing(key, async { None }));
        draw(&mut active, vec![]);
        assert!(active.is_none());

        let (tx, updates) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        active = Some(Import {
            key,
            relink: None,
            picker: None,
            choice: Choice::Default,
            immediate: false,
            phase: Phase::Reading(Job {
                cancel: cancel.clone(),
                updates,
                total: 2,
                done: 0,
                bytes: 0,
            }),
        });
        tx.send(Update::Read(1, 1048576)).unwrap();
        let panel = draw(&mut active, vec![]);
        text_position(&panel.shapes, "Reading 1 / 2 files · 1.0 MiB");
        text_position(&panel.shapes, "50%");
        let pos = text_position(&panel.shapes, "Cancel");
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        draw(&mut active, vec![Event::PointerMoved(pos), button(true)]);
        draw(&mut active, vec![button(false)]);
        assert!(active.is_none());
        assert!(cancel.load(Relaxed));
        assert!(tx.send(Update::Read(2, 2097152)).is_err());
    }
}
