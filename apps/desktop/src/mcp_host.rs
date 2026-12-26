// SPDX-License-Identifier: AGPL-3.0-only

use std::io;

use eframe::egui::{self, Context};
use ndms_export::{ExportError, ExportFormat, ExportOptions, ExportReport};
use ndms_mcp::{
    ExportDepth, ExportFormat as RequestedFormat, ExportKind, ExportRequest, HostAction,
    HostOutcome, HostRequest, HostRequestError, McpServer, SessionActionKind,
};
use ndms_session::ProjectSession;

use crate::{Desktop, ExportDraft, files::ExportMode, playback::Playback};

mod appearance;
mod history;
mod midi;
mod presets;
mod recorder;
mod samples;
mod scene_capture;

const SESSION_ACTIONS: &[SessionActionKind] = &[
    SessionActionKind::LaunchScene,
    SessionActionKind::LaunchSlot,
    SessionActionKind::LaunchSlotVelocity,
    SessionActionKind::ReleaseSlot,
    SessionActionKind::StopSlot,
    SessionActionKind::StopScene,
    SessionActionKind::StopAll,
    SessionActionKind::CancelScene,
    SessionActionKind::CancelSlot,
    SessionActionKind::BackToArrangement,
];

#[derive(Default)]
pub(super) struct Grants {
    session: bool,
    launch: bool,
    diagnostics: bool,
    allow_export: bool,
    allow_recorder: bool,
    recorder: recorder::Review,
    appearance: appearance::Reviews,
    scene_capture: Option<HostRequest>,
    samples: samples::Reviews,
    history: history::Reviews,
    midi: midi::Grants,
    presets: presets::PresetGrants,
    pending: Option<HostRequest>,
    writing: Option<HostRequest>,
    exports: u64,
}

impl Grants {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, server: &mut McpServer) {
        self.midi.show(ui, server);
        if server.has_toolset("session") {
            ui.checkbox(&mut self.session, "Share Session playback positions");
            ui.checkbox(&mut self.launch, "Allow Session commands during playback");
        }
        if server.has_toolset("core") || server.has_toolset("session") {
            ui.checkbox(
                &mut self.allow_recorder,
                "Review recording and scene capture requests",
            );
        }
        if server.has_toolset("library") {
            self.presets.controls(ui);
        }
        if server.has_toolset("project") {
            self.history.show_settings(ui);
        }
        if server.has_toolset("settings") {
            ui.checkbox(
                &mut self.diagnostics,
                "Share output rate, dropouts and DSP load",
            );
            self.appearance.controls(ui);
        }
        if server.has_toolset("export") {
            ui.checkbox(&mut self.allow_export, "Review export requests");
            ui.small("You choose the destination for each approved export.");
        }
    }

    fn sync(
        &mut self,
        server: &mut McpServer,
        playback: &Playback,
        recording: &crate::record::RecordingState,
        session: &ProjectSession,
    ) -> io::Result<()> {
        server.set_session_runtime(if self.session {
            playback.session_view(session).map(|mut view| {
                recording.share_slot_capture(&mut view);
                view
            })
        } else {
            None
        })?;
        server.set_engine_diagnostics(if self.diagnostics {
            playback.diagnostics(session)
        } else {
            None
        })?;
        server.set_session_actions(if self.launch { SESSION_ACTIONS } else { &[] });
        server.set_export_requests_enabled(self.allow_export);
        server.set_recorder_requests_enabled(self.allow_recorder);
        server.set_loop_record_mode_view(recording.loop_record_replace());
        self.history.sync(server, session)
    }

    pub(super) fn finish_export(
        &mut self,
        result: &Result<ExportReport, ExportError>,
        session: &ProjectSession,
    ) {
        let Some(request) = self.writing.take() else {
            return;
        };
        let outcome = match (request.action(), result) {
            (HostAction::Export(spec), Ok(_)) if spec.kind == ExportKind::Master => {
                self.exports += 1;
                Ok(HostOutcome::ExportedMaster {
                    receipt: format!("export-{}", self.exports),
                })
            }
            (HostAction::Export(_), Ok(report)) => u32::try_from(report.files.len())
                .map(|count| HostOutcome::ExportedStems { count })
                .map_err(|_| HostRequestError::Failed),
            (_, Err(ExportError::Cancelled)) => Err(HostRequestError::Denied),
            _ => Err(HostRequestError::Failed),
        };
        request.finish(outcome, session.stamp());
    }
}

fn export_draft(spec: &ExportRequest) -> ExportDraft {
    let format = match (spec.format, spec.depth) {
        (RequestedFormat::Wav, ExportDepth::Float32) => ExportFormat::WavF32,
        (RequestedFormat::Wav, ExportDepth::Pcm16) => ExportFormat::Wav16,
        (RequestedFormat::Wav, ExportDepth::Pcm24) => ExportFormat::Wav24,
        (RequestedFormat::Flac, ExportDepth::Pcm16) => ExportFormat::Flac16,
        (RequestedFormat::Flac, _) => ExportFormat::Flac24,
        (RequestedFormat::Mp3, _) => ExportFormat::Mp3,
    };
    let start = spec.start_beat + 1.0;
    ExportDraft {
        options: ExportOptions {
            format,
            mp3_bitrate_kbps: spec.bitrate_kbps,
            ..Default::default()
        },
        beats: Some((start, start + spec.total_beats)),
        end_beat: start + spec.total_beats,
        mode: match spec.kind {
            ExportKind::Master => ExportMode::Mix,
            ExportKind::Stems => ExportMode::Stems,
        },
        stems_folder: "NDMS stems".into(),
    }
}

impl Desktop {
    pub(super) fn stop_mcp(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.scripts.clear_mcp_publication();
            self.mcp.scripts = Default::default();
        }
        self.revoke_mcp_recording();
        self.revoke_mcp_scene_capture();
        self.analysis.clear_mcp();
        self.downloads.clear_mcp();
        if self.mcp.host.writing.is_some()
            && let Some(job) = &self.export
        {
            job.cancel();
        }
        self.playback.withdraw_session_requests();
        self.playback.allow_external_midi(None);
        self.settings.revert_mcp_theme();
        self.mcp.host = Grants::default();
        self.mcp.allow_transport = false;
        self.mcp.server = None;
    }

    pub(super) fn sync_mcp_grants(&mut self) -> io::Result<()> {
        if !self.mcp.host.allow_recorder {
            self.revoke_mcp_recording();
            self.revoke_mcp_scene_capture();
            if let Some(workspace) = &self.workspace {
                self.mcp.host.recorder.revoke(workspace.session.stamp());
            }
        }
        let (Some(server), Some(workspace)) = (&mut self.mcp.server, &self.workspace) else {
            return Ok(());
        };
        let session = &workspace.session;
        self.analysis.sync_mcp(server)?;
        self.analysis
            .sync_analysis_requests(server, session.stamp());
        self.analysis.sync_sample_loads(server, session.stamp())?;
        self.downloads.sync_mcp(server, session.stamp())?;
        self.mcp
            .host
            .sync(server, &self.playback, &self.recording, session)?;
        let permission = self.mcp.host.midi.output_permission(
            session.stamp().generation,
            server.has_toolset("arrangement"),
            self.playback.playing || self.playback.preparing,
            self.playback.external_midi_failed(),
        );
        self.playback.allow_external_midi(permission);
        server.set_midi_route_view(self.mcp.host.midi.view(
            session.stamp().generation,
            self.recording.selected_midi_source(),
            !self.recording.busy() && self.modal.is_none() && self.after_export.is_none(),
        ));
        self.mcp.host.appearance.sync(server, &mut self.settings);
        self.mcp.host.presets.sync(server, &self.browser);
        if let Some(request) = &self.mcp.host.writing
            && (request.is_cancelled() || request.expected_stamp() != session.stamp())
            && let Some(job) = &self.export
        {
            job.cancel();
        }
        Ok(())
    }

    pub(super) fn route_mcp_request(&mut self, ctx: &Context, request: HostRequest) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        if request.expected_stamp() != stamp || request.is_cancelled() {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        match request.action() {
            HostAction::Downloads(_) => self.downloads.submit_mcp(request, stamp, ctx),
            HostAction::Session(_) => self.playback.submit_session(&workspace.session, request),
            HostAction::Recorder(_) => {
                self.mcp
                    .host
                    .recorder
                    .submit(request, stamp, self.recording.active_take_journal())
            }
            HostAction::Appearance(_) | HostAction::Theme(_) => {
                self.mcp.host.appearance.submit(request, stamp)
            }
            HostAction::Analysis(_) => self
                .analysis
                .submit_mcp_analysis(request, &workspace.session),
            HostAction::SampleLoad(_) => {
                self.mcp
                    .host
                    .samples
                    .submit(request, &self.analysis, &workspace.session)
            }
            HostAction::ProjectHistory(_) => self.mcp.host.history.submit(request, stamp),
            HostAction::SavePreset(_) => self.mcp.host.presets.submit(request, &workspace.session),
            HostAction::Export(_) if self.mcp.host.pending.is_none() && self.export.is_none() => {
                self.mcp.host.pending = Some(request);
            }
            HostAction::Export(_) => request.finish(Err(HostRequestError::Unavailable), stamp),
        }
    }

    pub(super) fn mcp_reviews(&mut self, ctx: &Context) {
        if self.review_mcp_history(ctx) {
            return;
        }
        let Some(workspace) = self
            .workspace
            .as_mut()
            .filter(|_| self.mcp.server.is_some())
        else {
            return;
        };
        let stamp = workspace.session.stamp();
        if self.mcp.host.presets.show(
            ctx,
            &workspace.session,
            &mut self.browser,
            !self.recording.busy() && self.modal.is_none() && self.after_export.is_none(),
        ) {
            return;
        }
        let (shown, approved) = self.mcp.host.recorder.show(
            ctx,
            &workspace.session,
            self.recording.active_take_journal(),
        );
        if shown {
            if let Some(request) = approved {
                if matches!(
                    request.action(),
                    HostAction::Recorder(ndms_mcp::RecorderAction::CaptureScene { .. })
                ) {
                    self.approve_mcp_scene_capture(ctx, request);
                } else {
                    self.approve_mcp_recording(ctx, request);
                }
            }
            return;
        }
        if self.downloads.show_mcp_confirmation(ctx, stamp) {
            return;
        }
        if self.analysis.review_mcp_analysis(
            ctx,
            &workspace.title(),
            &workspace.session,
            self.recording.busy() || self.export.is_some(),
        ) {
            return;
        }
        let (showed, changed) = self.mcp.host.samples.show(
            ctx,
            &self.analysis,
            &mut workspace.session,
            self.recording.busy(),
            self.playback.beat,
        );
        if showed {
            if changed {
                self.revision_changed(ctx);
            }
            return;
        }
        if self
            .mcp
            .host
            .appearance
            .show(ctx, stamp, &mut self.settings)
        {
            return;
        }
        let Some(request) = self.mcp.host.pending.take() else {
            return;
        };
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        if self.export.is_some() || self.recording.busy() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let HostAction::Export(spec) = request.action() else {
            return;
        };
        let draft = export_draft(spec);
        let modal = egui::Modal::new("mcp-export-approval".into()).show(ctx, |ui| {
            ui.set_width(390.0);
            ui.heading("Review local MCP export");
            ui.label(format!("Project · {}", workspace.title()));
            ui.label(format!("Requested name · {}", spec.suggested_name));
            ui.label(format!(
                "{:?} · {:?} · {} Hz",
                draft.mode, draft.options.format, draft.options.sample_rate
            ));
            if draft.options.format == ExportFormat::Mp3 {
                ui.label(format!("{} kbps", spec.bitrate_kbps));
            }
            ui.label(format!(
                "Start at beat {} · {} beats",
                spec.start_beat + 1.0,
                spec.total_beats
            ));
            if draft.mode == ExportMode::Stems {
                ui.label(format!(
                    "A new “{}” folder will be created.",
                    draft.stems_folder
                ));
            }
            ui.small(
                "The client only receives a receipt or a file count. It cannot choose a path.",
            );
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Decline").clicked() {
                    return Some(false);
                }
                ui.button("Choose destination…").clicked().then_some(true)
            })
            .inner
        });
        if modal.inner == Some(true) {
            match self.begin_export(&draft, ctx, Some(&request)) {
                Ok(true) => self.mcp.host.writing = Some(request),
                Ok(false) => request.finish(Err(HostRequestError::Denied), stamp),
                Err(message) => {
                    request.finish(Err(HostRequestError::Failed), stamp);
                    self.error("Could not start export", message);
                }
            }
        } else if modal.inner == Some(false) || modal.should_close() {
            request.finish(Err(HostRequestError::Denied), stamp);
        } else {
            self.mcp.host.pending = Some(request);
        }
    }
}
