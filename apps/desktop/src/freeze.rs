// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement freeze adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use eframe::egui::{self, Context};
use ndms_export::{ExportError, freeze_track_with_progress};
use ndms_project::{MAX_STATE_BYTES, ProjectDocument};
use ndms_racks::{RackKind, RackState};
use ndms_session::{Command, CommandSnapshot, EditPreview, Stamp, TrackId};
use serde_json::Value;

use crate::{
    Action, Desktop, Transition, operation_progress, playback::HostedPlan, settings::Language, song,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Edit {
    Freeze,
    Unfreeze,
}

impl Edit {
    pub(crate) fn of(row: &Value) -> Option<Self> {
        if !matches!(row["type"].as_i64().unwrap_or(0), 0 | 1) {
            return None;
        }
        if row["frozenState"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        {
            return Some(Self::Unfreeze);
        }
        (row["frozenState"].is_null()
            && row["instrument"]["kind"].as_i64() != Some(19)
            && row["instrument"]["builtinKind"].as_i64() != Some(19))
        .then_some(Self::Freeze)
    }

    pub(crate) fn label(self, count: usize, language: Language) -> String {
        match (self, count) {
            (Self::Freeze, 1) => language.text("Freeze track").into(),
            (Self::Unfreeze, 1) => language.text("Unfreeze track").into(),
            (Self::Freeze, _) => language
                .text("Freeze {count} tracks")
                .replace("{count}", &count.to_string()),
            (Self::Unfreeze, _) => language
                .text("Unfreeze {count} tracks")
                .replace("{count}", &count.to_string()),
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Availability {
    pub(crate) edit_block: Option<&'static str>,
    pub(crate) capture_block: Option<&'static str>,
}

impl Availability {
    pub(crate) fn blocked(self, edit: Edit) -> Option<&'static str> {
        match edit {
            Edit::Freeze => self.edit_block.or(self.capture_block),
            Edit::Unfreeze => self.edit_block,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Progress {
    index: usize,
    completed: u64,
    total: u64,
}

struct Capture<P> {
    snapshot: CommandSnapshot,
    document: ProjectDocument,
    plan: P,
    tracks: Vec<(TrackId, usize)>,
    end_frame: u64,
    sample_rate: u32,
}

#[derive(Debug)]
enum Failure {
    Blocked(&'static str),
    Render(ExportError),
    Edit(ndms_session::SessionError),
}

impl From<ExportError> for Failure {
    fn from(error: ExportError) -> Self {
        Self::Render(error)
    }
}

pub(crate) struct Job {
    stamp: Stamp,
    count: usize,
    pub(crate) transition: Option<Transition>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Progress>>,
    result: mpsc::Receiver<Result<EditPreview, Failure>>,
}

impl Job {
    fn start(
        ctx: &Context,
        stamp: Stamp,
        capture: Capture<
            impl FnOnce(&ProjectDocument) -> Result<HostedPlan, String> + Send + 'static,
        >,
    ) -> std::io::Result<Self> {
        let (sender, result) = mpsc::channel();
        let job = Self {
            stamp,
            count: capture.tracks.len(),
            transition: None,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(Progress::default())),
            result,
        };
        let cancel = job.cancel.clone();
        let latest = job.progress.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-freeze".into())
            .spawn(move || {
                let result = capture.render(&cancel, |progress| {
                    if let Ok(mut latest) = latest.lock() {
                        *latest = progress;
                    }
                });
                let _ = sender.send(result);
                ctx.request_repaint();
            })?;
        Ok(job)
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), ExportError> {
    if cancel.load(Ordering::Acquire) {
        Err(ExportError::Cancelled)
    } else {
        Ok(())
    }
}

impl<P: FnOnce(&ProjectDocument) -> Result<HostedPlan, String>> Capture<P> {
    fn render(
        self,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Progress),
    ) -> Result<EditPreview, Failure> {
        check_cancel(cancel)?;
        let plan = (self.plan)(&self.document).map_err(ExportError::Encoding)?;
        for &(_, track) in &self.tracks {
            check_cancel(cancel)?;
            plan.validate_freeze_track(&self.document, track)
                .map_err(Failure::Blocked)?;
            validate_racks(&self.document, track)?;
        }
        let mut commands = Vec::with_capacity(self.tracks.len());
        for (index, &(track, row)) in self.tracks.iter().enumerate() {
            check_cancel(cancel)?;
            progress(Progress {
                index,
                ..Progress::default()
            });
            let report = |completed, total| {
                progress(Progress {
                    index,
                    completed,
                    total,
                })
            };
            let frozen = if plan.is_active() {
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                {
                    freeze_track_with_progress(
                        &self.document,
                        row,
                        self.end_frame,
                        self.sample_rate,
                        cancel,
                        |doc, rate| plan.prepare_offline(doc, rate, cancel),
                        report,
                    )
                }
                #[cfg(not(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                )))]
                {
                    return Err(Failure::Blocked(
                        "Hosted plug-in freeze is unavailable on this platform.",
                    ));
                }
            } else {
                freeze_track_with_progress(
                    &self.document,
                    row,
                    self.end_frame,
                    self.sample_rate,
                    cancel,
                    |doc, rate| plan.prepare_custom_offline(doc, rate),
                    report,
                )
            }?;
            check_cancel(cancel)?;
            commands.push(Command::SetTrackFreeze {
                track,
                state: Some(frozen.into_state()?),
            });
        }
        check_cancel(cancel)?;
        let preview = self.snapshot.preview(&commands).map_err(Failure::Edit)?;
        check_cancel(cancel)?;
        Ok(preview)
    }
}

fn validate_racks(doc: &ProjectDocument, track: usize) -> Result<(), Failure> {
    let row = &doc.manifest()["tracks"][track];
    let instrument = &row["instrument"];
    let instrument_rack = match instrument["kind"].as_i64() {
        Some(3) => Some(RackKind::Instrument),
        Some(4) => Some(RackKind::Drum),
        _ => None,
    };
    let racks = instrument_rack
        .into_iter()
        .map(|kind| (kind, instrument))
        .chain(
            song::array(&row["devices"])
                .iter()
                .filter(|device| device["builtinKind"].as_i64() == Some(5))
                .map(|device| (RackKind::Audio, device)),
        )
        .chain(
            song::array(&row["midiEffects"])
                .iter()
                .filter(|device| device["kind"].as_i64() == Some(6))
                .map(|device| (RackKind::Midi, device)),
        );
    for (kind, device) in racks.filter(|(_, device)| device["bypassed"] != true) {
        let state = ndms_racks::read_state(doc, kind, device["state"].as_str())
            .map_err(|_| Failure::Blocked("A track rack could not be read for freeze."))?;
        if rack_has_unavailable_device(&state) {
            return Err(Failure::Blocked(
                "A rack contains an active device unavailable for freeze.",
            ));
        }
    }
    Ok(())
}

fn rack_has_unavailable_device(rack: &RackState) -> bool {
    rack.chains.iter().any(|chain| {
        let instrument = &chain.instrument;
        (!instrument.bypassed
            && (!instrument.plugin_id.is_empty()
                || matches!(instrument.kind, 19 | 20)
                || instrument
                    .payload
                    .rack()
                    .is_some_and(rack_has_unavailable_device)))
            || chain.effects.iter().any(|effect| {
                !effect.bypassed
                    && (effect.kind < 0 || effect.kind == 28 || !effect.plugin_id.is_empty())
            })
            || chain.midi.iter().any(|effect| {
                !effect.bypassed
                    && (effect.kind < 0 || effect.kind == 7 || !effect.plugin_id.is_empty())
            })
    })
}

impl Desktop {
    pub(crate) fn freeze_availability(&self) -> Availability {
        let edit_block = if self.operation_modal_active()
            || self.modal.is_some()
            || self.pending_project_save.is_some()
            || self.consolidation.is_some()
            || self.exit_approved
        {
            Some("Another operation is in progress.")
        } else if self.recording.busy() {
            Some("Finish recording before changing freeze state.")
        } else {
            None
        };
        let capture_block = if self.playback.playing || self.playback.preparing {
            Some("Stop playback before freezing tracks.")
        } else if self
            .workspace
            .as_ref()
            .is_some_and(|ws| ws.assets.validation.is_none())
        {
            Some("Waiting for the arrangement to load…")
        } else if self
            .workspace
            .as_ref()
            .is_none_or(|ws| ws.song.end_beat <= 0.0)
        {
            Some("There are no arrangement clips to freeze.")
        } else {
            None
        };
        Availability {
            edit_block,
            capture_block,
        }
    }

    pub(crate) fn edit_track_freeze(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        edit: Edit,
        tracks: Vec<TrackId>,
    ) {
        let language = self.settings.preview().language;
        let tr = |label: &'static str| language.text(label);
        if let Some(reason) = self.freeze_availability().blocked(edit) {
            self.status(tr(reason));
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        if workspace.session.stamp() != stamp {
            self.status(tr("The project changed before the freeze edit."));
            return;
        }
        let rows = &workspace.session.document().manifest()["tracks"];
        let target_rows: Option<Vec<_>> = tracks
            .into_iter()
            .map(|track| {
                let row = workspace.session.track_index(track)?;
                (Edit::of(&rows[row]) == Some(edit)).then_some((track, row))
            })
            .collect();
        let Some(tracks) = target_rows.filter(|tracks| !tracks.is_empty()) else {
            self.status(tr("The selected tracks cannot change freeze state."));
            return;
        };
        if edit == Edit::Unfreeze {
            let commands: Vec<_> = tracks
                .into_iter()
                .map(|(track, _)| Command::SetTrackFreeze { track, state: None })
                .collect();
            let workspace = self.workspace.as_mut().expect("workspace checked above");
            match workspace.session.apply(stamp, &commands) {
                Ok(_) => {
                    self.revision_changed(ctx);
                    self.status(tr("Tracks unfrozen"));
                }
                Err(error) => self.error(tr("Could not unfreeze tracks"), error),
            }
            return;
        }
        let sample_rate = self
            .playback
            .active_render_sample_rate()
            .unwrap_or(song::EXPORT_RATE);
        let end_frame = workspace
            .song
            .tempo
            .beat_to_frame(workspace.song.end_beat, sample_rate);
        // PCM alone must fit. FrozenState also checks the encoded tempo and routing metadata.
        if end_frame.saturating_add(2 * u64::from(sample_rate))
            >= (MAX_STATE_BYTES / size_of::<[f32; 2]>()) as u64
        {
            self.status(tr("The arrangement is too long to freeze."));
            return;
        }
        if end_frame == 0 {
            self.status(tr("There are no arrangement clips to freeze."));
            return;
        }
        let job = (|| {
            let capture = Capture {
                snapshot: workspace.session.command_snapshot(),
                document: workspace
                    .session
                    .playback_document()
                    .map_err(|error| error.to_string())?
                    .into_owned(),
                plan: self.playback.freeze_plan(&workspace.session)?,
                tracks,
                end_frame,
                sample_rate,
            };
            Job::start(ctx, stamp, capture).map_err(|error| error.to_string())
        })();
        match job {
            Ok(job) => {
                self.freeze = Some(job);
                self.status(tr("Freezing tracks…"));
                ctx.request_repaint();
            }
            Err(error) => self.error(tr("Could not freeze tracks"), error),
        }
    }

    pub(crate) fn cancel_freeze(&self) {
        if let Some(job) = &self.freeze {
            job.cancel();
        }
    }

    pub(crate) fn tick_freeze(&mut self, ctx: &Context) {
        let Some(job) = &self.freeze else { return };
        let changed = self
            .workspace
            .as_ref()
            .is_none_or(|ws| ws.session.stamp() != job.stamp);
        if changed || self.playback.playing || self.playback.preparing || self.recording.busy() {
            job.cancel();
        }
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Failure::Blocked("The freeze worker stopped."))
            }
        };
        let mut job = self
            .freeze
            .take()
            .expect("result belongs to the active freeze");
        let language = self.settings.preview().language;
        let tr = |label: &'static str| language.text(label);
        if changed {
            self.status(tr("The project changed while tracks were being frozen."));
        } else if job.cancelling() || matches!(result, Err(Failure::Render(ExportError::Cancelled)))
        {
            self.status(tr("Track freeze cancelled"));
        } else {
            let error_title = tr("Could not freeze tracks");
            match result {
                Ok(preview) => {
                    let workspace = self
                        .workspace
                        .as_mut()
                        .expect("current project stamp checked");
                    match workspace.session.commit_preview(preview) {
                        Ok(_) => {
                            self.revision_changed(ctx);
                            self.status(tr("Tracks frozen"));
                        }
                        Err(error) => self.error(error_title, error),
                    }
                }
                Err(Failure::Blocked(reason)) => self.error(error_title, tr(reason)),
                Err(Failure::Render(error)) => self.error(error_title, error),
                Err(Failure::Edit(error)) => self.error(error_title, error),
            }
        }
        if let Some(transition) = job.transition.take() {
            self.request_transition(transition, ctx);
        }
    }

    pub(crate) fn show_freeze_progress(&self, ctx: &Context, actions: &mut Vec<Action>) {
        let Some(job) = &self.freeze else { return };
        let language = self.settings.preview().language;
        let tr = |label: &'static str| language.text(label);
        let p = job
            .progress
            .try_lock()
            .map_or_else(|_| Progress::default(), |latest| *latest);
        let label = format!("{} {}/{}", tr("Rendering track"), p.index + 1, job.count);
        let rendered = operation_progress::fraction(p.completed, p.total).unwrap_or(0.0);
        let fraction = (p.index as f32 + rendered) / job.count as f32;
        if operation_progress::show(
            ctx,
            "track-freeze-progress",
            tr("Freezing tracks…"),
            (
                if p.total == 0 {
                    tr("Preparing track freeze…")
                } else {
                    &label
                },
                Some(fraction),
            ),
            job.cancelling().then(|| tr("Cancelling…")),
            tr("Cancel freeze"),
        ) {
            actions.push(Action::CancelFreeze);
        }
    }
}

pub(crate) fn menu(
    ui: &mut egui::Ui,
    language: Language,
    availability: Availability,
    session: &ndms_session::ProjectSession,
    targets: &[TrackId],
    action: &mut Option<(Edit, Vec<TrackId>)>,
) {
    let rows = &session.document().manifest()["tracks"];
    for edit in [Edit::Freeze, Edit::Unfreeze] {
        let tracks: Vec<_> = targets
            .iter()
            .copied()
            .filter(|&id| {
                session
                    .track_index(id)
                    .is_some_and(|row| Edit::of(&rows[row]) == Some(edit))
            })
            .collect();
        if tracks.is_empty() {
            continue;
        }
        let blocked = availability.blocked(edit);
        let mut response = ui.add_enabled(
            blocked.is_none(),
            egui::Button::new(edit.label(tracks.len(), language)),
        );
        if let Some(reason) = blocked {
            response = response.on_disabled_hover_text(language.text(reason));
        }
        if response.clicked() {
            *action = Some((edit, tracks));
            ui.close();
        }
    }
}
