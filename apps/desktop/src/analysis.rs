// SPDX-License-Identifier: AGPL-3.0-only

mod clip;
mod clip_drums;
mod clip_midi;
mod clip_stems;
mod jobs;
mod mcp;
mod models;
mod sharing;
pub(crate) use ndms_instruments::detect_root;
pub(crate) use {
    clip::ClipAnalysis, clip_drums::DrumMidiMode, clip_midi::MidiMode, jobs::LiltModels,
    sharing::SampleCandidate,
};

use crate::settings::loc;
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex, mpsc},
    task::{Context as TaskContext, Poll, Wake, Waker},
    time::Duration,
};

use eframe::egui::{self, Context, Ui};
use ndms_analysis::{
    AnalysisError, AssetStatus, Cancellation, Job, Model, Progress, Stage, runtime_pin,
};

use crate::settings::Language;

use ndms_session::AudioAnalysisEdit;

use jobs::{
    AUDIO_EXTENSIONS, Assets, MAX_CANDIDATES, MAX_SECONDS, Operation, Output, SampleProfile,
    file_label,
};
use sharing::Sharing;

#[derive(Default)]
pub(crate) struct AnalysisPanel {
    models: models::Manager,
    operation: Operation,
    assets: Option<Assets>,
    source: Option<PathBuf>,
    candidates: Vec<PathBuf>,
    output: Option<Arc<Output>>,
    saved: Option<PathBuf>,
    dialog: Option<Dialog>,
    worker: Option<Worker>,
    clip_edit: Option<(ClipAnalysis, Result<Box<AudioAnalysisEdit>, String>)>,
    /// A clip whose analysis goes on once its model is installed.
    waiting: Option<clip::Waiting>,
    error: Option<String>,
    latest_samples: Option<Arc<[SampleProfile]>>,
    retain_sample_audio: bool,
    sharing: Sharing,
    mcp: mcp::Review,
}

type Dialog = Pin<Box<dyn Future<Output = Option<Selection>>>>;

enum Selection {
    Install(models::Import),
    Assets(PathBuf),
    Source(PathBuf),
    Candidates(Vec<PathBuf>),
    McpSamples(Vec<PathBuf>),
    Destination(PathBuf),
}

#[derive(Clone, Copy)]
enum Task {
    Manage(models::Change),
    Verify,
    Analyze,
    McpSamples,
    Convert,
    Clip(ClipAnalysis),
    Save,
}

impl Task {
    fn converting(self) -> bool {
        matches!(self, Self::Convert | Self::Clip(_))
    }

    fn label(self) -> &'static str {
        match self {
            Self::Manage(action) => action.label(),
            Self::McpSamples => "Preparing samples for review",
            Self::Verify => "Checking asset sizes and SHA-256",
            Self::Analyze | Self::Convert | Self::Clip(_) => "Analyzing audio",
            Self::Save => "Writing the new project",
        }
    }
}

enum Completed {
    Managed(Box<models::Inventory>),
    Assets(Assets),
    Analysis(Output),
    McpSamples(Arc<[SampleProfile]>),
    McpAnalysis(Result<Box<ndms_session::AudioAnalysisEdit>, ndms_mcp::HostRequestError>),
    Clip(Box<AudioAnalysisEdit>),
    InvalidModelAssets(AnalysisError),
    Saved(PathBuf),
}

struct Worker {
    task: Task,
    cancellation: Arc<Cancellation>,
    progress: Arc<Mutex<Option<Progress>>>,
    result: mpsc::Receiver<Result<Completed, String>>,
}

struct Repaint(Context);

impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

impl AnalysisPanel {
    pub(crate) fn lilt_models(&self) -> Option<LiltModels> {
        let assets = self.assets.as_ref()?;
        if assets.runtime != Some(AssetStatus::Verified)
            || assets.lilt != Some([AssetStatus::Verified; 2])
        {
            return None;
        }
        Some(LiltModels {
            folder: assets.folder.clone(),
            pair: self.lilt_pair()?,
        })
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        open: &mut bool,
        language: Language,
    ) -> Option<PathBuf> {
        self.poll_worker();
        self.restore_models(ctx);
        self.poll_dialog(ctx);
        if !*open {
            self.models.close();
            self.show_conversion_progress(ctx, language);
            return None;
        }
        let mut project = None;
        egui::Window::new(loc("Audio analysis"))
            .default_width(560.0)
            .open(open)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for operation in [
                        Operation::Transcription,
                        Operation::Separation,
                        Operation::Similarity,
                    ] {
                        ui.add_enabled_ui(self.worker.is_none() && self.dialog.is_none(), |ui| {
                            if ui
                                .selectable_label(
                                    !self.models.visible && self.operation == operation,
                                    operation.title(),
                                )
                                .clicked()
                            {
                                self.models.close();
                                if self.operation != operation {
                                    self.operation = operation;
                                    self.output = None;
                                    self.saved = None;
                                    self.error = None;
                                }
                            }
                        });
                    }
                    if ui
                        .selectable_label(self.models.visible, "AI models")
                        .clicked()
                    {
                        self.models.visible = true;
                    }
                });
                ui.separator();
                if let Some(error) = &self.error {
                    ui.colored_label(crate::theme::role("Danger"), error);
                }
                self.show_progress(ui, ctx);
                ui.add_enabled_ui(self.worker.is_none() && self.dialog.is_none(), |ui| {
                    if self.models.visible {
                        self.show_models(ui, ctx, language);
                        return;
                    }
                    self.show_setup(ui, ctx);
                    self.show_output(ui, ctx, &mut project);
                });
            });
        self.show_conversion_progress(ctx, language);
        project
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn stage_conversion_for_test(&mut self) {
        self.clip_edit = Some((ClipAnalysis::Stems, Err("Synthetic conversion".into())));
    }

    pub(crate) fn converting(&self) -> bool {
        self.clip_edit.is_some()
            || self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.task.converting())
    }

    pub(crate) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        self.dialog = None;
        self.clip_edit = None;
        if let Some(worker) = self.worker.take() {
            if !matches!(worker.task, Task::Save) {
                worker.cancellation.cancel();
            }
            shutdown.watch("audio analysis", move || {
                crate::shutdown::received(&worker.result, |error| {
                    *error == AnalysisError::Cancelled.to_string()
                })
            });
        }
    }

    pub(crate) fn discard_conversion(&mut self) {
        self.clip_edit = None;
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.task.converting())
            && let Some(worker) = self.worker.take()
        {
            worker.cancellation.cancel();
        }
    }

    fn show_conversion_progress(&self, ctx: &Context, language: Language) {
        let Some(worker) = self
            .worker
            .as_ref()
            .filter(|worker| worker.task.converting())
        else {
            return;
        };
        let (label, fraction) = Self::progress(worker);
        if crate::operation_progress::show(
            ctx,
            "audio-conversion-progress",
            language.text(match worker.task {
                Task::Clip(ClipAnalysis::Stems) => "Separating stems",
                _ => "Converting audio",
            }),
            (language.text(label), fraction),
            worker
                .cancellation
                .is_cancelled()
                .then(|| language.text("Cancelling…")),
            language.text("Cancel operation"),
        ) {
            worker.cancellation.cancel();
        }
    }

    fn show_setup(&mut self, ui: &mut Ui, ctx: &Context) {
        if let Some(model) = self.operation.model() {
            ui.label(match model {
                Model::BasicPitch => {
                    "Basic Pitch converts the selected audio into editable MIDI notes."
                }
                Model::HtDemucs => {
                    "HTDemucs separates the selected audio into drums, bass, other and vocals."
                }
            });
            if ndms_analysis::ONNX_ENABLED && runtime_pin().is_some() {
                ui.horizontal(|ui| {
                    if ui.button(loc("Choose model folder…")).clicked() {
                        self.open_dialog(ctx, async {
                            crate::chooser::AsyncFileDialog::new()
                                .set_title("Choose a folder with the pinned ONNX assets")
                                .pick_folder()
                                .await
                                .map(|folder| Selection::Assets(folder.path().to_owned()))
                        });
                    }
                    if let Some(folder) = self.assets.as_ref().map(|assets| &assets.folder) {
                        ui.label(file_label(folder));
                        if ui.button(loc("Clear models")).clicked() {
                            self.invalidate_model_sharing();
                            self.error = None;
                        }
                    }
                });
                self.asset_status(ui);
            } else {
                ui.label(loc(
                    "This build or platform does not support the pinned ONNX Runtime.",
                ));
            }
        } else {
            ui.label(loc(
                "Rank selected samples by timbre. This operation runs locally without a model.",
            ));
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(loc("Choose source audio…")).clicked() {
                self.open_dialog(ctx, async {
                    audio_picker("Choose the source audio")
                        .pick_file()
                        .await
                        .map(|file| Selection::Source(file.path().to_owned()))
                });
            }
            if let Some(source) = &self.source {
                ui.label(file_label(source));
            }
        });
        if self.operation == Operation::Separation {
            ui.label(loc("WAV, FLAC or MP3, from 0.1 seconds to 10 minutes."));
        } else {
            ui.label(format!("WAV, FLAC or MP3, up to {MAX_SECONDS} seconds."));
        }
        if self.operation == Operation::Similarity {
            ui.horizontal(|ui| {
                if ui.button(loc("Choose candidate samples…")).clicked() {
                    self.open_dialog(ctx, async {
                        audio_picker("Choose candidate samples")
                            .pick_files()
                            .await
                            .map(|files| {
                                Selection::Candidates(
                                    files
                                        .into_iter()
                                        .map(|file| file.path().to_owned())
                                        .collect(),
                                )
                            })
                    });
                }
                ui.label(format!("{} selected", self.candidates.len()));
            });
            ui.checkbox(
                &mut self.retain_sample_audio,
                loc("Keep candidate audio for reviewed MCP loading"),
            );
        }
        let ready = self.source.is_some()
            && match self.operation.model() {
                Some(model) => self
                    .assets
                    .as_ref()
                    .is_some_and(|assets| assets.ready(model)),
                None => !self.candidates.is_empty(),
            };
        if ui
            .add_enabled(
                ready,
                egui::Button::new(match self.operation {
                    Operation::Transcription => "Transcribe to MIDI",
                    Operation::Separation => "Separate stems",
                    Operation::Similarity => "Find similar samples",
                }),
            )
            .clicked()
            && let Some(source) = self.source.clone()
        {
            let folder = self.assets.as_ref().map(|assets| assets.folder.clone());
            let candidates = self.candidates.clone();
            let operation = self.operation;
            let retain_samples = self.retain_sample_audio;
            if operation == Operation::Similarity {
                self.invalidate_sample_sharing();
            }
            let task = if operation == Operation::Similarity {
                Task::Analyze
            } else {
                Task::Convert
            };
            self.start(ctx, task, move |job| {
                match jobs::run_with_samples(
                    operation,
                    &source,
                    &candidates,
                    folder.as_deref(),
                    retain_samples,
                    job,
                ) {
                    Ok(result) => Ok(Completed::Analysis(result)),
                    Err(error @ AnalysisError::Asset(_)) => {
                        Ok(Completed::InvalidModelAssets(error))
                    }
                    Err(error) => Err(error.to_string()),
                }
            });
        }
    }

    fn asset_status(&self, ui: &mut Ui) {
        let Some(runtime) = runtime_pin() else { return };
        let assets = self.assets.as_ref();
        egui::Grid::new("local-analysis-models")
            .striped(true)
            .show(ui, |ui| {
                for (file, status) in [
                    (
                        runtime.library.name,
                        assets.and_then(|assets| assets.runtime),
                    ),
                    (
                        Model::BasicPitch.pin().name,
                        assets.map(|assets| assets.pitch),
                    ),
                    (
                        Model::HtDemucs.pin().name,
                        assets.map(|assets| assets.demucs),
                    ),
                ]
                .into_iter()
                .chain(
                    self.lilt_pair()
                        .as_ref()
                        .map(|pair| pair.pins())
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .map(|(index, pin)| {
                            (
                                pin.name,
                                assets.and_then(|assets| assets.lilt.map(|status| status[index])),
                            )
                        }),
                ) {
                    ui.label(file);
                    match status {
                        Some(AssetStatus::Verified) => {
                            ui.label(loc("Verified"));
                        }
                        Some(status) => {
                            ui.colored_label(crate::theme::role("Danger"), status.to_string());
                        }
                        None => {
                            ui.label(loc("Folder not selected"));
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn progress(worker: &Worker) -> (&'static str, Option<f32>) {
        let Some(progress) = worker.progress.lock().ok().and_then(|value| *value) else {
            return (worker.task.label(), None);
        };
        let stage = match progress.stage {
            Stage::Download => "Downloading model files",
            Stage::Verify => "Checking SHA-256",
            Stage::PrepareAudio => "Preparing audio",
            Stage::Inference => "Running the model",
            Stage::Decode => "Preparing results",
            Stage::Similarity if matches!(worker.task, Task::McpSamples) => worker.task.label(),
            Stage::Similarity => "Comparing samples",
        };
        (
            stage,
            crate::operation_progress::fraction(progress.completed, progress.total),
        )
    }

    fn show_progress(&self, ui: &mut Ui, ctx: &Context) {
        let Some(worker) = self
            .worker
            .as_ref()
            .filter(|worker| !worker.task.converting())
        else {
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(80));
        let (label, fraction) = Self::progress(worker);
        crate::operation_progress::indicator(ui, label, fraction);
        if ui
            .add_enabled(
                !worker.cancellation.is_cancelled(),
                egui::Button::new(loc("Cancel operation")),
            )
            .clicked()
        {
            worker.cancellation.cancel();
        }
    }

    fn show_output(&mut self, ui: &mut Ui, ctx: &Context, open: &mut Option<PathBuf>) {
        let Some(output) = &self.output else { return };
        ui.separator();
        let filename = match &**output {
            Output::Midi(notes) if notes.is_empty() => {
                ui.label(loc("No notes were detected."));
                return;
            }
            Output::Midi(notes) => {
                ui.label(format!("{} editable notes detected.", notes.len()));
                "Transcription.nota"
            }
            Output::Stems(_) => {
                ui.label(loc("Four stereo stems are ready to save as tracks."));
                "Separated Stems.nota"
            }
            Output::Matches { rows, skipped, .. } => {
                ui.label(loc("Matches, closest first"));
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for row in rows {
                            ui.label(format!("{}  ·  {:.3}", row.name, row.distance));
                        }
                    });
                if *skipped != 0 {
                    ui.label(format!(
                        "{skipped} duplicate or unreadable candidates skipped."
                    ));
                }
                return;
            }
        };
        if ui.button(loc("Save as new editable project…")).clicked() {
            self.open_dialog(ctx, async move {
                crate::chooser::AsyncFileDialog::new()
                    .set_title("Save a separate NDMS project")
                    .add_filter("NDMS project", &["nota"])
                    .set_file_name(filename)
                    .save_file()
                    .await
                    .map(|file| Selection::Destination(file.path().to_owned()))
            });
        }
        if let Some(saved) = &self.saved {
            ui.horizontal(|ui| {
                ui.label(format!("Saved {}", file_label(saved)));
                if ui.button(loc("Open saved project…")).clicked() {
                    *open = Some(saved.clone());
                }
            });
        }
    }

    fn open_dialog(
        &mut self,
        ctx: &Context,
        dialog: impl Future<Output = Option<Selection>> + 'static,
    ) {
        if self.worker.is_none() && self.dialog.is_none() {
            self.dialog = Some(Box::pin(dialog));
            ctx.request_repaint();
        }
    }

    fn poll_dialog(&mut self, ctx: &Context) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let waker = Waker::from(Arc::new(Repaint(ctx.clone())));
        let Poll::Ready(selection) = dialog.as_mut().poll(&mut TaskContext::from_waker(&waker))
        else {
            return;
        };
        self.dialog = None;
        match selection {
            Some(Selection::Install(import)) => self.install_model(ctx, import),
            Some(Selection::Assets(folder)) => {
                self.invalidate_model_sharing();
                self.start(ctx, Task::Verify, move |job| {
                    jobs::checked_assets(folder, job)
                        .map(Completed::Assets)
                        .map_err(|error| error.to_string())
                });
            }
            Some(Selection::Source(source)) => {
                self.invalidate_sample_sharing();
                self.source = Some(source);
                self.output = None;
                self.saved = None;
                self.error = None;
            }
            Some(Selection::McpSamples(paths)) => self.prepare_mcp_samples(ctx, paths),
            Some(Selection::Candidates(candidates)) => {
                if candidates.len() > MAX_CANDIDATES {
                    self.error = Some(format!("Choose at most {MAX_CANDIDATES} candidate files."));
                } else {
                    self.invalidate_sample_sharing();
                    self.candidates = candidates;
                    self.output = None;
                    self.saved = None;
                    self.error = None;
                }
            }
            Some(Selection::Destination(destination)) => {
                if destination
                    .extension()
                    .and_then(|extension| extension.to_str())
                    != Some("nota")
                {
                    self.error = Some("Use a new project name ending in .nota.".into());
                } else if let Some(output) = self.output.clone() {
                    self.start(ctx, Task::Save, move |job| {
                        jobs::save(&output, &destination, job.cancellation)?;
                        Ok(Completed::Saved(destination))
                    });
                }
            }
            None => (),
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        task: Task,
        execute: impl FnOnce(&mut Job<'_>) -> Result<Completed, String> + Send + 'static,
    ) {
        if self.worker.is_some() {
            return;
        }
        let cancellation = Arc::new(Cancellation::default());
        let progress = Arc::new(Mutex::new(None));
        let worker_cancel = cancellation.clone();
        let worker_progress = progress.clone();
        let (send, result) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let launched = std::thread::Builder::new()
            .name("ndms-analysis".into())
            .spawn(move || {
                let mut job = Job {
                    cancellation: &worker_cancel,
                    progress: &mut |value| {
                        if let Ok(mut progress) = worker_progress.lock() {
                            *progress = Some(value);
                        }
                    },
                };
                let _ = send.send(execute(&mut job));
                ctx.request_repaint();
            });
        self.error = None;
        match launched {
            Ok(_) => {
                self.worker = Some(Worker {
                    task,
                    cancellation,
                    progress,
                    result,
                })
            }
            Err(_) => self.error = Some("Could not start the audio analysis worker.".into()),
        }
    }

    fn poll_worker(&mut self) {
        let Some(worker) = &self.worker else { return };
        let result = match worker.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("The audio analysis worker stopped.".into())
            }
        };
        let cancelled = worker.cancellation.is_cancelled();
        let task = worker.task;
        self.worker = None;
        if let Task::Clip(kind) = task {
            let edit = match result {
                _ if cancelled => Err(AnalysisError::Cancelled.to_string()),
                Ok(Completed::Clip(edit)) => Ok(edit),
                Ok(Completed::InvalidModelAssets(error)) => {
                    self.invalidate_model_sharing();
                    Err(error.to_string())
                }
                Err(error) => Err(error),
                _ => unreachable!("clip analysis returns an edit"),
            };
            self.clip_edit = Some((kind, edit));
            return;
        }
        match result {
            Ok(Completed::Managed(installed)) => self.apply_models(*installed, task),
            Ok(Completed::Assets(assets)) => self.assets = Some(assets),
            Ok(Completed::McpSamples(profiles)) => {
                if !cancelled {
                    self.latest_samples = Some(profiles);
                }
            }
            Ok(Completed::Analysis(_)) if cancelled => {
                self.error = Some(AnalysisError::Cancelled.to_string());
            }
            Ok(Completed::Analysis(output)) => {
                if let Output::Matches { profiles, .. } = &output {
                    self.latest_samples = Some(profiles.clone());
                }
                self.output = Some(Arc::new(output));
                self.saved = None;
            }
            Ok(Completed::McpAnalysis(result)) => {
                if self.mcp_analysis_running() {
                    self.mcp.completed = Some(if cancelled {
                        Err(ndms_mcp::HostRequestError::Disconnected)
                    } else {
                        result.map(|edit| *edit)
                    });
                }
            }
            Ok(Completed::Clip(_)) => unreachable!("only clip analysis returns a local edit"),
            Ok(Completed::InvalidModelAssets(error)) => {
                self.invalidate_model_sharing();
                self.error = Some(error.to_string());
            }
            Ok(Completed::Saved(path)) => self.saved = Some(path),
            Err(error) if matches!(task, Task::McpSamples) => self.sharing.error = Some(error),
            Err(error) => {
                if self.mcp_analysis_running() {
                    self.mcp.completed = Some(Err(ndms_mcp::HostRequestError::Failed));
                }
                self.error = Some(error);
            }
        }
    }
}

impl Drop for AnalysisPanel {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.cancellation.cancel();
        }
    }
}

fn audio_picker(title: &str) -> crate::chooser::AsyncFileDialog {
    crate::chooser::AsyncFileDialog::new()
        .set_title(title)
        .add_filter("Audio", AUDIO_EXTENSIONS)
}

#[cfg(test)]
mod tests;
