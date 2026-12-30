// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement freeze adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod bounce;
pub(crate) use bounce::BounceSource;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

use eframe::egui::{self, Color32, Context, Painter, Pos2, Rect, Stroke, StrokeKind, vec2};
use ndms_export::{ExportError, freeze_track_with_progress};
use ndms_project::{LEGACY_FREEZE_REVISION, MAX_STATE_BYTES, PreparedAudio, ProjectDocument};
use ndms_racks::{RackKind, RackState};
use ndms_session::{
    Command, CommandSnapshot, EditPreview, ProjectSession, RackHostedAddress, Stamp, TrackId,
    live_freeze,
};
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{
    Action, Desktop, Transition, Workspace, operation_progress, playback::HostedPlan,
    settings::Language, song,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Edit {
    Freeze,
    Unfreeze,
    LiveFreeze,
    Unlink,
    BeginSource,
    Done,
    Discard,
    Flatten,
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

    pub(crate) fn entries(session: &ProjectSession, track: TrackId) -> &'static [Self] {
        if let Some(link) = session.live_freeze_link(track) {
            return if link.editing {
                &[Self::Unlink, Self::Done, Self::Discard, Self::Flatten]
            } else {
                &[Self::Unlink, Self::BeginSource, Self::Flatten]
            };
        }
        let Some(index) = session.track_index(track) else {
            return &[];
        };
        match Self::of(&session.document().manifest()["tracks"][index]) {
            Some(Self::Freeze) => &[Self::Freeze, Self::LiveFreeze],
            Some(Self::Unfreeze) => &[Self::Unfreeze, Self::Flatten],
            _ => &[],
        }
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
            (Self::LiveFreeze | Self::Unlink, _) => language.text("Live freeze").into(),
            (Self::BeginSource, _) => language.text("Edit source").into(),
            (Self::Done, _) => language.text("Done (re-freeze)").into(),
            (Self::Discard, _) => language.text("Discard").into(),
            (Self::Flatten, _) => language.text("Flatten").into(),
        }
    }
    pub(crate) fn control(
        self,
        ui: &mut egui::Ui,
        count: usize,
        language: Language,
        blocked: Option<&'static str>,
    ) -> egui::Response {
        let label = self.label(count, language);
        let response = if matches!(self, Self::LiveFreeze | Self::Unlink) {
            ui.add_enabled(
                blocked.is_none(),
                egui::Checkbox::new(&mut (self == Self::Unlink), label),
            )
        } else {
            ui.add_enabled(blocked.is_none(), egui::Button::new(label))
        };
        if let Some(reason) = blocked {
            response.on_disabled_hover_text(language.text(reason))
        } else {
            response
        }
    }
}

pub(crate) struct LegacyConfirmation {
    stamp: Stamp,
    edit: Edit,
    target: TrackId,
    source: TrackId,
    bounce: TrackId,
    source_label: String,
    bounce_label: String,
}

impl LegacyConfirmation {
    fn pair(session: &ProjectSession, track: TrackId) -> Option<live_freeze::Link> {
        let link = session.live_freeze_link(track)?;
        let index = session.track_index(link.source)?;
        let tracks = &session.document().manifest()["tracks"];
        (!tracks[index][LEGACY_FREEZE_REVISION].is_null()).then_some(link)
    }

    fn new(workspace: &Workspace, edit: Edit, target: TrackId, link: live_freeze::Link) -> Self {
        let label = |id| {
            let track = workspace
                .song
                .track(id)
                .expect("linked track is in the song");
            format!("{} · {}", track.number, track.title)
        };
        Self {
            stamp: workspace.session.stamp(),
            edit,
            target,
            source: link.source,
            bounce: link.bounce,
            source_label: label(link.source),
            bounce_label: label(link.bounce),
        }
    }

    pub(crate) fn show(
        &self,
        ctx: &Context,
        language: Language,
    ) -> egui::ModalResponse<Option<bool>> {
        let tr = |label: &'static str| language.text(label);
        let (message, confirm) = match self.edit {
            Edit::Unlink => (
                "Delete the bounced track and reactivate the source track.",
                "Delete bounced track",
            ),
            Edit::Done => (
                "Replace all audio clips on the bounced track with a new render of the source track.",
                "Replace bounced audio",
            ),
            Edit::Flatten => (
                "Delete the source track and keep the bounced audio.",
                "Confirm flatten",
            ),
            _ => unreachable!("only destructive live freeze edits need confirmation"),
        };
        egui::Modal::new("legacy-live-freeze".into()).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 32.0).clamp(1.0, 420.0));
            ui.label(crate::theme::strong(tr("Confirm linked tracks"), 21.0));
            ui.label(tr("This older project linked tracks by position. Check both tracks before continuing."));
            ui.label(format!("{} · {}", tr("Source track"), self.source_label));
            ui.label(format!("{} · {}", tr("Bounced track"), self.bounce_label));
            ui.label(tr(message));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Cancel")).clicked() {
                    Some(false)
                } else if ui.button(tr(confirm)).clicked() {
                    Some(true)
                } else {
                    None
                }
            }).inner
        })
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Availability {
    pub(crate) edit_block: Option<&'static str>,
    pub(crate) capture_block: Option<&'static str>,
    changing_playback: bool,
    pub(crate) recording: bool,
}

impl Availability {
    /// Pasting bounced audio renders like a freeze, but it changes no freeze state.
    pub(crate) fn paste_blocked(self) -> Option<&'static str> {
        if self.recording {
            return Some(crate::FINISH_RECORDING);
        }
        self.blocked(Edit::Freeze)
    }

    pub(crate) fn blocked(self, edit: Edit) -> Option<&'static str> {
        match edit {
            Edit::Freeze | Edit::LiveFreeze | Edit::Done => self.edit_block.or(self.capture_block),
            Edit::Flatten if self.changing_playback => self
                .edit_block
                .or(Some("Stop playback before flattening a track.")),
            _ => self.edit_block,
        }
    }

    pub(crate) fn blocked_for(
        self,
        edit: Edit,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<&'static str> {
        self.blocked(edit).or_else(|| {
            if !matches!(
                edit,
                Edit::LiveFreeze | Edit::BeginSource | Edit::Done | Edit::Flatten
            ) {
                return None;
            }
            let manifest = session.document().manifest();
            let blocked = |id| {
                session
                    .track_index(id)
                    .and_then(|index| live_freeze::bounce_block(manifest, index))
            };
            if let Some(link) = session.live_freeze_link(track) {
                blocked(link.source).or_else(|| blocked(link.bounce))
            } else {
                blocked(track)
            }
        })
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
    edit: Edit,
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

#[derive(Clone, Copy)]
enum Operation {
    Freeze(Edit),
    Flatten(usize),
    Paste(TrackId),
}

pub(crate) struct Job {
    stamp: Stamp,
    count: usize,
    operation: Operation,
    pub(crate) transition: Option<Transition>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Progress>>,
    result: mpsc::Receiver<Result<EditPreview, Failure>>,
}

impl Job {
    /// Block until the worker has rendered the tracks or failed.
    #[cfg(test)]
    pub(crate) fn wait_for_worker(&mut self) {
        crate::record::stepped::wait_for_result(&mut self.result);
    }

    fn start(
        ctx: &Context,
        stamp: Stamp,
        operation: Operation,
        count: usize,
        render: impl FnOnce(&Arc<AtomicBool>, &mut dyn FnMut(Progress)) -> Result<EditPreview, Failure>
        + Send
        + 'static,
    ) -> std::io::Result<Self> {
        let (sender, result) = mpsc::channel();
        let job = Self {
            stamp,
            count,
            operation,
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
                let result = render(&cancel, &mut |progress| {
                    if let Ok(mut latest) = latest.lock() {
                        *latest = progress;
                    }
                });
                let _ = sender.send(result);
                ctx.request_repaint();
            })?;
        Ok(job)
    }

    pub(crate) fn shutdown(self, shutdown: &mut crate::shutdown::Shutdown) {
        self.cancel();
        shutdown.watch("track freeze", move || {
            crate::shutdown::received(&self.result, |error| {
                matches!(error, Failure::Render(ExportError::Cancelled))
            })
        });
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
        cancel: &Arc<AtomicBool>,
        mut progress: impl FnMut(Progress),
    ) -> Result<EditPreview, Failure> {
        check_cancel(cancel)?;
        let plan = (self.plan)(&self.document).map_err(ExportError::Encoding)?;
        for &(_, track) in &self.tracks {
            check_cancel(cancel)?;
            plan.validate_freeze_track(&self.document, track)
                .map_err(Failure::Blocked)?;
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
                        |doc, rate| plan.prepare_capture(doc, rate, cancel),
                        report,
                    )
                }
                #[cfg(not(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                )))]
                {
                    return Err(Failure::Blocked(
                        "Offline plug-in rendering is unavailable on this platform.",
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
            if let Some(mode) = match self.edit {
                Edit::LiveFreeze => Some(live_freeze::Capture::Start),
                Edit::Done => Some(live_freeze::Capture::Done),
                _ => None,
            } {
                let asset =
                    PreparedAudio::stage(frozen.into_audio(), 2).map_err(ExportError::from)?;
                check_cancel(cancel)?;
                return self
                    .snapshot
                    .preview_track_bounce(track, mode, asset)
                    .map_err(Failure::Edit);
            }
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

pub(super) fn validate_racks(
    doc: &ProjectDocument,
    track: usize,
    approved: impl Fn(Option<usize>, RackHostedAddress, ndms_plugins::PluginId) -> bool,
) -> Result<(), &'static str> {
    let row = &doc.manifest()["tracks"][track];
    let instrument = &row["instrument"];
    let instrument_rack = match instrument["kind"].as_i64() {
        Some(3) => Some(RackKind::Instrument),
        Some(4) => Some(RackKind::Drum),
        _ => None,
    };
    let racks = instrument_rack
        .into_iter()
        .map(|kind| (kind, None, instrument))
        .chain(
            song::array(&row["devices"])
                .iter()
                .enumerate()
                .filter(|(_, device)| device["builtinKind"].as_i64() == Some(5))
                .map(|(slot, device)| (RackKind::Audio, Some(slot), device)),
        )
        .chain(
            song::array(&row["midiEffects"])
                .iter()
                .filter(|device| device["kind"].as_i64() == Some(6))
                .map(|device| (RackKind::Midi, None, device)),
        );
    let mut audio_budget = ndms_racks::RackReadBudget::default();
    for (kind, rack, device) in racks.filter(|(_, _, device)| device["bypassed"] != true) {
        let reference = device["state"].as_str();
        let state = match kind {
            RackKind::Audio => audio_budget.read(doc, kind, reference),
            _ => ndms_racks::read_state(doc, kind, reference),
        }
        .map_err(|_| "A rack on this track could not be read.")?;
        if rack_has_unavailable_device(&state, None, &|address, id| {
            kind != RackKind::Midi && approved(rack, address, id)
        }) {
            return Err(
                "Approve active rack plug-ins and disable unsupported devices before rendering.",
            );
        }
    }
    Ok(())
}

fn rack_has_unavailable_device(
    rack: &RackState,
    drum: Option<usize>,
    approved: &impl Fn(RackHostedAddress, ndms_plugins::PluginId) -> bool,
) -> bool {
    rack.chains.iter().enumerate().any(|(chain_index, chain)| {
        let authorized = |child: &ndms_racks::Child, slot| {
            let address = RackHostedAddress {
                drum,
                chain: chain_index,
                slot,
            };
            child.is_hosted_effect()
                && child
                    .plugin_id
                    .parse()
                    .is_ok_and(|id| approved(address, id))
        };
        let instrument = &chain.instrument;
        (!instrument.bypassed
            && (matches!(instrument.kind, 19 | 20)
                || (!instrument.plugin_id.is_empty() && !authorized(instrument, None))
                || instrument.payload.rack().is_some_and(|child| {
                    drum.is_some()
                        || rack_has_unavailable_device(child, Some(chain_index), approved)
                })))
            || chain.effects.iter().enumerate().any(|(slot, effect)| {
                !effect.bypassed
                    && (effect.kind < 0 || effect.kind == 28 || !effect.plugin_id.is_empty())
                    && !authorized(effect, Some(slot))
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
            || self.device_editor.has_live_moves()
            || self.exit_approved
        {
            Some("Another operation is in progress.")
        } else if self.recording.busy() {
            Some("Finish recording before changing freeze state.")
        } else {
            None
        };
        let changing_playback = self.playback.playing || self.playback.preparing;
        let capture_block = if changing_playback {
            Some("Stop playback before rendering tracks.")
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
            changing_playback,
            recording: self.recording.busy(),
        }
    }

    pub(crate) fn edit_track_freeze(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        edit: Edit,
        tracks: Vec<TrackId>,
        confirmed_pair: Option<(TrackId, TrackId)>,
    ) {
        let language = self.settings.preview().ui_language();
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
        let single = tracks.first().copied().filter(|_| tracks.len() == 1);
        if tracks.is_empty()
            || (!matches!(edit, Edit::Freeze | Edit::Unfreeze) && single.is_none())
            || !tracks
                .iter()
                .all(|&track| Edit::entries(&workspace.session, track).contains(&edit))
        {
            self.status(tr("The selected tracks cannot change freeze state."));
            return;
        }
        if let Some(reason) = single.and_then(|track| {
            self.freeze_availability()
                .blocked_for(edit, &workspace.session, track)
        }) {
            self.status(tr(reason));
            return;
        }
        if matches!(edit, Edit::Unlink | Edit::Done | Edit::Flatten) {
            let track = single.expect("one live freeze or flatten target");
            let legacy = LegacyConfirmation::pair(&workspace.session, track);
            if let Some(pair) = confirmed_pair {
                if legacy.map(|link| (link.source, link.bounce)) != Some(pair) {
                    self.status(tr("The project changed before the freeze edit."));
                    return;
                }
            } else if let Some(link) = legacy {
                self.modal = Some(crate::Modal::LegacyFreeze(LegacyConfirmation::new(
                    workspace, edit, track, link,
                )));
                return;
            }
            if edit == Edit::Flatten {
                if confirmed_pair.is_some() {
                    self.confirm_flatten(ctx, stamp, track);
                } else {
                    self.modal = Some(crate::Modal::FlattenTrack(stamp, track));
                }
                return;
            }
        }
        if edit == Edit::Unfreeze {
            let commands: Vec<_> = tracks
                .into_iter()
                .map(|track| Command::SetTrackFreeze { track, state: None })
                .collect();
            self.apply_freeze_edit(ctx, stamp, &commands, None, "Tracks unfrozen");
            return;
        }
        if let Some((link_edit, status)) = match edit {
            Edit::Unlink => Some((live_freeze::Edit::Unlink, "Track unfrozen")),
            Edit::BeginSource => Some((live_freeze::Edit::Begin, "Editing the live freeze source")),
            Edit::Discard => Some((live_freeze::Edit::Discard, "Restored the previous bounce")),
            _ => None,
        } {
            let track = single.expect("one live freeze target");
            let source = workspace
                .session
                .live_freeze_link(track)
                .expect("linked target checked")
                .source;
            self.apply_freeze_edit(
                ctx,
                stamp,
                &[Command::EditTrackBounce {
                    track,
                    edit: link_edit,
                }],
                Some(source),
                status,
            );
            return;
        }
        let tracks: Vec<_> = tracks
            .into_iter()
            .map(|track| {
                let track = workspace
                    .session
                    .live_freeze_link(track)
                    .map_or(track, |link| link.source);
                (
                    track,
                    workspace.session.track_index(track).expect("track checked"),
                )
            })
            .collect();
        let sample_rate = self
            .playback
            .active_render_sample_rate()
            .unwrap_or(song::EXPORT_RATE);
        let end_beat = if matches!(edit, Edit::LiveFreeze | Edit::Done) {
            workspace
                .song
                .tracks
                .iter()
                .filter(|row| {
                    workspace
                        .session
                        .live_freeze_link(row.id)
                        .is_none_or(|link| link.bounce != row.id)
                })
                .flat_map(|row| &row.clips)
                .map(|clip| clip.end)
                .fold(0.0, f64::max)
        } else {
            workspace.song.end_beat
        };
        let clock = &workspace.song.tempo;
        let mut end_frame = clock.beat_to_frame(end_beat, sample_rate);
        if end_frame == 0 && edit == Edit::Done {
            let prior = workspace
                .session
                .live_freeze_link(tracks[0].0)
                .and_then(|link| {
                    workspace
                        .song
                        .tracks
                        .iter()
                        .find(|track| track.id == link.bounce)
                })
                .and_then(|track| {
                    track
                        .clips
                        .iter()
                        .map(|clip| clip.end)
                        .max_by(f64::total_cmp)
                });
            if let Some(prior) = prior {
                end_frame = clock
                    .beat_to_frame(prior, sample_rate)
                    .saturating_sub(2 * u64::from(sample_rate))
                    .max(1);
            }
        }
        // PCM alone must fit. FrozenState also checks the encoded tempo and routing metadata.
        let limit = if edit == Edit::Freeze {
            MAX_STATE_BYTES / size_of::<[f32; 2]>()
        } else {
            PreparedAudio::MAX_VERIFIED_FRAMES
        };
        if end_frame.saturating_add(2 * u64::from(sample_rate)) >= limit as u64 {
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
                edit,
            };
            Job::start(
                ctx,
                stamp,
                Operation::Freeze(edit),
                capture.tracks.len(),
                move |cancel, report| capture.render(cancel, report),
            )
            .map_err(|error| error.to_string())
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

    fn apply_freeze_edit(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        commands: &[Command],
        selection: Option<TrackId>,
        status: &'static str,
    ) {
        let workspace = self.workspace.as_mut().expect("workspace checked");
        let language = self.settings.preview().ui_language();
        match workspace.session.apply(stamp, commands) {
            Ok(_) => {
                if let Some(track) = selection {
                    workspace.arrangement.select(track);
                }
                self.revision_changed(ctx);
                self.status(language.text(status));
            }
            Err(error) => self.error(language.text("Could not change freeze state"), error),
        }
    }

    pub(crate) fn confirm_legacy_freeze(
        &mut self,
        ctx: &Context,
        confirmation: LegacyConfirmation,
    ) {
        self.edit_track_freeze(
            ctx,
            confirmation.stamp,
            confirmation.edit,
            vec![confirmation.target],
            Some((confirmation.source, confirmation.bounce)),
        );
    }

    pub(crate) fn confirm_flatten(&mut self, ctx: &Context, stamp: Stamp, track: TrackId) {
        let language = self.settings.preview().ui_language();
        let Some(workspace) = &self.workspace else {
            return;
        };
        if workspace.session.stamp() != stamp
            || !Edit::entries(&workspace.session, track).contains(&Edit::Flatten)
        {
            self.status(language.text("The project changed before the freeze edit."));
            return;
        }
        if let Some(reason) =
            self.freeze_availability()
                .blocked_for(Edit::Flatten, &workspace.session, track)
        {
            self.status(language.text(reason));
            return;
        }
        if let Some(link) = workspace.session.live_freeze_link(track) {
            self.apply_freeze_edit(
                ctx,
                stamp,
                &[Command::EditTrackBounce {
                    track,
                    edit: live_freeze::Edit::FlattenLink,
                }],
                Some(link.bounce),
                "Track flattened to audio",
            );
            return;
        }
        let row = workspace.session.track_index(track).expect("track checked");
        let sample_rate = self
            .playback
            .active_render_sample_rate()
            .unwrap_or(song::EXPORT_RATE);
        let snapshot = workspace.session.command_snapshot();
        let document = match workspace.session.playback_document() {
            Ok(document) => document.into_owned(),
            Err(error) => {
                self.error(language.text("Could not flatten track"), error);
                return;
            }
        };
        let job = Job::start(ctx, stamp, Operation::Flatten(row), 1, move |cancel, _| {
            check_cancel(cancel)?;
            let stage = || -> Result<PreparedAudio, ExportError> {
                let frozen = ndms_engine::freeze_blob::Frozen::read_track(
                    &document,
                    row,
                    sample_rate.into(),
                )?;
                let tempo = TempoMap::from_manifest(document.manifest())?;
                Ok(PreparedAudio::stage(
                    frozen.flattened_audio(&tempo, sample_rate)?,
                    2,
                )?)
            };
            let asset = stage()?;
            check_cancel(cancel)?;
            snapshot
                .preview_track_bounce(track, live_freeze::Capture::Flatten, asset)
                .map_err(Failure::Edit)
        });
        match job {
            Ok(job) => {
                self.freeze = Some(job);
                self.status(language.text("Flattening track…"));
                ctx.request_repaint();
            }
            Err(error) => self.error(language.text("Could not flatten track"), error),
        }
    }

    pub(crate) fn cancel_freeze(&self) {
        if let Some(job) = &self.freeze {
            job.cancel();
        }
    }

    pub(crate) fn tick_freeze(&mut self, ctx: &Context) {
        let Some(job) = &self.freeze else { return };
        let paste = matches!(job.operation, Operation::Paste(_));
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
            Err(mpsc::TryRecvError::Disconnected) => Err(Failure::Blocked(if paste {
                "The bounce worker stopped."
            } else {
                "The freeze worker stopped."
            })),
        };
        let mut job = self
            .freeze
            .take()
            .expect("result belongs to the active freeze");
        let language = self.settings.preview().ui_language();
        let tr = |label: &'static str| language.text(label);
        if changed {
            self.status(tr(if paste {
                "The project changed during the bounce."
            } else {
                "The project changed while tracks were being frozen."
            }));
        } else if job.cancelling() || matches!(result, Err(Failure::Render(ExportError::Cancelled)))
        {
            self.status(tr(if paste {
                "Bounce cancelled"
            } else {
                "Track freeze cancelled"
            }));
        } else {
            let error_title = tr(match job.operation {
                Operation::Paste(_) => "Could not paste bounced audio",
                Operation::Flatten(_) => "Could not flatten track",
                Operation::Freeze(_) => "Could not freeze tracks",
            });
            match result {
                Ok(preview) => {
                    let workspace = self
                        .workspace
                        .as_mut()
                        .expect("current project stamp checked");
                    match workspace.session.commit_preview(preview) {
                        Ok(_) => {
                            if let Operation::Flatten(row) = job.operation
                                && let Some(track) = workspace.session.track_id(row)
                            {
                                workspace.arrangement.select(track);
                            }
                            self.revision_changed(ctx);
                            if let Operation::Paste(track) = job.operation
                                && let Some(workspace) = &mut self.workspace
                            {
                                workspace.arrangement.select_consolidated(
                                    &workspace.session,
                                    &workspace.song,
                                    vec![(track, None)],
                                    true,
                                );
                            }
                            self.status(tr(match job.operation {
                                Operation::Paste(_) => "Pasted bounced audio",
                                Operation::Flatten(_) => "Track flattened to audio",
                                Operation::Freeze(Edit::LiveFreeze) => "Track live frozen",
                                Operation::Freeze(Edit::Done) => "Track re-frozen",
                                _ => "Tracks frozen",
                            }));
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
        let language = self.settings.preview().ui_language();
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
            tr(match job.operation {
                Operation::Paste(_) => "Bouncing audio…",
                Operation::Flatten(_) => "Flattening track…",
                Operation::Freeze(_) => "Freezing tracks…",
            }),
            (
                if p.total == 0 {
                    tr(if matches!(job.operation, Operation::Paste(_)) {
                        "Preparing bounce…"
                    } else {
                        "Preparing track freeze…"
                    })
                } else {
                    &label
                },
                Some(fraction),
            ),
            job.cancelling().then(|| tr("Cancelling…")),
            tr(if matches!(job.operation, Operation::Paste(_)) {
                "Cancel bounce"
            } else {
                "Cancel freeze"
            }),
        ) {
            actions.push(Action::CancelFreeze);
        }
    }
}

pub(crate) fn paint_link_badge(painter: &Painter, center: Pos2, source: bool, color: Color32) {
    let stroke = Stroke::new(1.25, color);
    if source {
        for offset in [-3.0, 3.0] {
            let link = Rect::from_center_size(center + vec2(offset, 0.0), vec2(5.5, 5.0));
            painter.rect_stroke(link, 2.0, stroke, StrokeKind::Inside);
        }
        painter.line_segment([center - vec2(2.0, 0.0), center + vec2(2.0, 0.0)], stroke);
    } else {
        for axis in [vec2(0.0, 5.0), vec2(4.3, 2.5), vec2(4.3, -2.5)] {
            painter.line_segment([center - axis, center + axis], stroke);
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
    let edits = if let [track] = targets {
        Edit::entries(session, *track)
    } else {
        &[Edit::Freeze, Edit::Unfreeze]
    };
    for &edit in edits {
        let tracks: Vec<_> = targets
            .iter()
            .copied()
            .filter(|&track| Edit::entries(session, track).contains(&edit))
            .collect();
        if tracks.is_empty() {
            continue;
        }
        let blocked = if let [track] = tracks.as_slice() {
            availability.blocked_for(edit, session, *track)
        } else {
            availability.blocked(edit)
        };
        if edit.control(ui, tracks.len(), language, blocked).clicked() {
            *action = Some((edit, tracks));
            ui.close();
        }
    }
}

#[test]
fn shutdown_waits_for_cancelled_freeze_and_discards_its_edit() {
    use std::time::Duration;
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::new(), &ctx);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let (release, held) = mpsc::channel();
    let (done, cancelled) = mpsc::channel();
    app.freeze = Some(
        Job::start(
            &ctx,
            stamp,
            Operation::Freeze(Edit::Freeze),
            1,
            move |cancel, _| {
                held.recv_timeout(Duration::from_secs(5)).unwrap();
                done.send(cancel.load(Ordering::Acquire)).unwrap();
                Err(Failure::Render(ExportError::Cancelled))
            },
        )
        .unwrap(),
    );
    app.request_transition(Transition::Quit, &ctx);
    assert!(app.exit_approved);
    let output = ctx.run(Default::default(), |ctx| app.poll_shutdown(ctx));
    assert!(
        !output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    release.send(()).unwrap();
    eframe::App::on_exit(&mut app, None);
    assert!(cancelled.try_recv().unwrap());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
