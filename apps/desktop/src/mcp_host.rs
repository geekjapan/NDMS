// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Context};
use ndms_export::{ExportError, ExportFormat, ExportOptions, ExportReport};
use ndms_mcp::{
    ExportDepth, ExportFormat as RequestedFormat, ExportKind, ExportRequest, HostAction,
    HostOutcome, HostRequest, HostRequestError, McpServer, SessionActionKind,
};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

use crate::{Desktop, ExportDraft, files::ExportMode, playback::Playback};

pub(crate) mod appearance;
#[cfg(test)]
pub(crate) use appearance::http_tests::{call as test_call, click_review as test_click_review};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod controllers;
#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_pointer_width = "64")
    )
))]
mod device_reading_tests;
#[cfg(test)]
mod export_tests;
mod factory_kit;
pub(crate) mod history;
#[cfg(all(
    test,
    any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_pointer_width = "64")
    )
))]
mod instrument_activity_tests;
#[cfg(test)]
mod master;
mod midi;
#[cfg(test)]
mod midi_effects_tests;
mod mixer;
pub(crate) mod mosaic_import;
pub(crate) mod mosaic_packs;
mod multisample;
mod plugins;
mod presets;
mod preview;
mod recorder;
mod samples;
mod scene_capture;
mod script_tools;
#[cfg(test)]
mod tempo_tests;
#[cfg(test)]
mod transfer;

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
    process_cpu: ndms_engine::system_usage::ProcessCpu,
    mixer: mixer::Grants,
    allow_export: bool,
    device_actions: bool,
    effect_meters: Option<crate::playback::DeviceMeters>,
    allow_recorder: bool,
    controls_project: Option<u64>,
    reenable_automation: bool,
    hosted_automation: bool,
    script_hosted_automation: bool,
    recorder: recorder::Review,
    appearance: appearance::Reviews,
    preview: preview::Reviews,
    scene_capture: Option<HostRequest>,
    script_drafts: bool,
    script_catalogs: bool,
    script_plugin_edits: bool,
    javascript_checks: script_tools::JavaScriptChecks,
    script_project: Option<u64>,
    samples: samples::Reviews,
    multisample: multisample::Reviews,
    factory_kits: factory_kit::Reviews,
    history: history::Reviews,
    midi: midi::Grants,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) controllers: controllers::Grants,
    presets: presets::PresetGrants,
    mosaic: mosaic_packs::Reviews,
    plugins: plugins::Grants,
    pending: Option<HostRequest>,
    writing: Option<HostRequest>,
    exports: u64,
    export_parent: Option<(u64, PathBuf, ndms_scripts::LibraryDirectoryIdentity)>,
}

impl Grants {
    pub(crate) fn shares_session(&self) -> bool {
        self.session
    }
    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    pub(crate) fn allow_script_export_for_test(&mut self) {
        self.allow_export = true;
    }

    pub(crate) fn needs_midi_inventory(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if self.controllers.share {
            return true;
        }
        self.midi.sharing
    }

    #[cfg(unix)]
    pub(crate) fn mosaic_packs_folder(&self) -> Option<&Path> {
        self.mosaic.presets_path()
    }

    #[cfg(not(unix))]
    pub(crate) fn mosaic_packs_folder(&self) -> Option<&Path> {
        None
    }

    #[cfg(unix)]
    pub(crate) fn take_mosaic_packs_changed(&mut self) -> bool {
        self.mosaic.take_packs_changed()
    }

    #[cfg(not(unix))]
    pub(crate) fn take_mosaic_packs_changed(&mut self) -> bool {
        false
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        server: &mut McpServer,
        recording: &crate::record::RecordingState,
        playback: &Playback,
        preferences: &crate::settings::Preferences,
    ) {
        self.midi.show(ui, server, preferences);
        if server.has_toolset("mixer") {
            self.mixer.show(ui, recording, playback, preferences);
        }
        if server.has_toolset("scripting") {
            ui.checkbox(
                &mut self.script_drafts,
                loc("Accept MCP JavaScript, tool patch and DSP drafts"),
            );
            ui.checkbox(
                &mut self.script_catalogs,
                loc("Let approved local scripts read shared catalogs for this project"),
            );
            ui.small(loc("Only shared presets, plug-ins, downloads, fonts and model status. No installation or state access."));
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if server.has_toolset("controllers") {
            self.controllers
                .show(ui, server.has_toolset("scripting"), preferences);
        }
        if server.has_toolset("instruments") {
            self.factory_kits.controls(ui);
        }
        if ["devices", "instruments", "plugins"]
            .into_iter()
            .any(|group| server.has_toolset(group))
        {
            ui.checkbox(
                &mut self.device_actions,
                loc("Allow built-in device commands for this project"),
            );
        }
        if server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.reenable_automation,
                loc("Allow resuming overridden automation"),
            );
            if crate::devices_editor::DeviceEditor::MCP_PLUGINS_AVAILABLE {
                ui.checkbox(
                    &mut self.hosted_automation,
                    loc("Share and edit automation for approved running plug-in effects and instruments"),
                );
                if server.has_toolset("scripting") {
                    ui.add_enabled(
                        self.hosted_automation,
                        egui::Checkbox::new(
                            &mut self.script_hosted_automation,
                            "Let approved local scripts describe plug-in parameters and add automation lanes",
                        ),
                    );
                }
            }
        }
        if server.has_toolset("session") {
            ui.checkbox(&mut self.session, loc("Share Session playback positions"));
            ui.checkbox(
                &mut self.launch,
                loc("Allow Session playback commands, including starting the clock"),
            );
        }
        if server.has_toolset("core") || server.has_toolset("session") {
            ui.checkbox(
                &mut self.allow_recorder,
                loc("Review recording and scene capture requests"),
            )
            .on_hover_text(loc(
                "With playback commands allowed, this includes a stop that ends the current take.",
            ));
        }
        if server.has_toolset("plugins")
            && crate::devices_editor::DeviceEditor::MCP_PLUGINS_AVAILABLE
        {
            self.plugins.controls(ui);
            if server.has_toolset("scripting") {
                ui.add_enabled(
                    self.script_project.is_some()
                        && self.script_catalogs
                        && self.plugins.catalog_shared(),
                    egui::Checkbox::new(
                        &mut self.script_plugin_edits,
                        "Let approved local scripts insert, replace, move and group bypassed plug-ins and map rack macros to running ones for this project",
                    ),
                )
                .on_disabled_hover_text(loc("Share the approved plug-in catalog and enable catalog reads for local scripts."));
            }
        }
        if server.has_toolset("library") {
            self.presets.controls(
                ui,
                server
                    .has_toolset("scripting")
                    .then_some(self.script_catalogs && self.script_project.is_some()),
            );
        }
        if server.has_toolset("instruments") {
            self.mosaic.controls(ui);
        }
        if server.has_toolset("project") {
            self.history.show_settings(ui);
        }
        if server.has_toolset("settings") {
            ui.checkbox(
                &mut self.diagnostics,
                loc("Share output rate, dropouts, DSP load, and MIDI effect and instrument activity"),
            );
            ui.small(loc(
                "Approved local scripts can also read output rate, dropouts and DSP load.",
            ));
            self.appearance.controls(ui, server);
            self.preview.controls(ui, server);
        }
        if server.has_toolset("export") {
            ui.checkbox(&mut self.allow_export, loc("Review export requests"));
            ui.small(loc("Choose each destination. The picker starts in the last approved export folder for this project."));
        }
    }

    fn sync_automation_tools(
        &mut self,
        server: &mut McpServer,
        playback: &Playback,
        session: Option<&ProjectSession>,
    ) {
        let session = session.filter(|s| self.controls_project == Some(s.stamp().generation));
        if let Some(session) = session {
            let hosted = if self.hosted_automation && server.has_toolset("arrangement") {
                playback.mcp_hosted_automation(session)
            } else {
                Vec::new()
            };
            server.set_automation_tools(session.stamp(), self.reenable_automation, hosted);
        }
        let eligible = session
            .filter(|_| self.hosted_automation)
            .map(|s| s.stamp().generation);
        if eligible.is_none() {
            self.script_hosted_automation = false;
        }
        server.share_hosted_automation_with_scripts(
            eligible.filter(|_| self.script_hosted_automation),
        );
    }

    fn sync_script_plugin_edits(&mut self, server: &mut McpServer, project: Option<u64>) {
        let eligible = project.filter(|&generation| {
            self.script_project == Some(generation)
                && self.script_catalogs
                && self.plugins.catalog_shared()
        });
        if eligible.is_none() {
            self.script_plugin_edits = false;
        }
        server
            .share_plugin_project_edits_with_scripts(eligible.filter(|_| self.script_plugin_edits));
    }

    fn sync(
        &mut self,
        server: &mut McpServer,
        playback: &Playback,
        recording: &crate::record::RecordingState,
        session: &ProjectSession,
        history: history::Saves,
    ) -> io::Result<()> {
        server.set_session_runtime(if self.session {
            playback.session_view(session).map(|mut view| {
                recording.share_slot_capture(session, &mut view);
                view
            })
        } else {
            None
        })?;
        server.set_engine_diagnostics(if self.diagnostics {
            playback.diagnostics(session, self.process_cpu.core_percent())
        } else {
            None
        })?;
        let stamp = session.stamp();
        if self.diagnostics {
            if playback.transport_applied()
                && let Some(meters) = playback.sounding_meters(session)
            {
                server.set_instrument_reader(stamp, playback.playing, move |session, track| {
                    meters.instrument_scope(session, track).cloned()
                });
            }
            if let Some(meters) = playback.device_meters(session) {
                server.set_midi_effect_reader(stamp, move |session, track, slot| {
                    meters.midi_effect(session, track, slot).cloned()
                });
            }
        }
        let loading = playback
            .mosaic_progress(session)
            .filter(|_| self.diagnostics)
            .and_then(|(address, progress)| {
                let ndms_instruments::MosaicAddress::Track(index) = address else {
                    return None;
                };
                let files = [progress.files_done, progress.files_total];
                Some((stamp, session.track_id(index)?, files))
            });
        server.set_mosaic_loading(loading);
        server
            .set_consolidation_sample_rate(stamp.generation, playback.active_render_sample_rate());
        if self.controls_project.replace(stamp.generation) != Some(stamp.generation) {
            self.device_actions = false;
            self.reenable_automation = false;
            self.hosted_automation = false;
        }
        server.set_device_actions_generation(self.device_actions.then_some(stamp.generation));
        playback.sync_mcp_effects(server, session, &mut self.effect_meters);
        self.sync_automation_tools(server, playback, Some(session));
        server.set_session_actions(if self.launch { SESSION_ACTIONS } else { &[] });
        if !self.allow_export
            || self
                .export_parent
                .as_ref()
                .is_some_and(|(generation, ..)| *generation != stamp.generation)
        {
            self.export_parent = None;
        }
        server.set_export_requests_enabled(self.allow_export);
        server.set_recorder_requests_enabled(self.allow_recorder);
        server.set_factory_kit_requests_enabled(self.factory_kits.enabled());
        server.set_loop_record_mode_view(recording.loop_record_replace());
        self.history.sync(server, session, history)
    }

    pub(super) fn export_parent(&self, request: &HostRequest) -> Option<&Path> {
        let (generation, path, identity) = self.export_parent.as_ref()?;
        (*generation == request.expected_stamp().generation
            && ndms_scripts::LibraryDirectory::open(path, false)
                .ok()?
                .identity()
                == *identity)
            .then_some(path)
    }

    pub(super) fn finish_export(
        &mut self,
        result: &Result<ExportReport, ExportError>,
        session: &ProjectSession,
    ) {
        let Some(request) = self.writing.take() else {
            return;
        };
        if let (HostAction::Export(spec), Ok(report)) = (request.action(), result)
            && !request.is_cancelled()
            && request.expected_stamp() == session.stamp()
            && let Some(file) = report.files.first()
        {
            let parent = match spec.kind {
                ExportKind::Master => file.parent(),
                ExportKind::Stems => file.parent().and_then(Path::parent),
            };
            self.export_parent = parent.and_then(|path| {
                let dir = ndms_scripts::LibraryDirectory::open(path, false).ok()?;
                Some((session.stamp().generation, path.to_owned(), dir.identity()))
            });
        }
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

fn has_stems(document: &ProjectDocument) -> bool {
    let tracks = document.manifest()["tracks"].as_array();
    tracks.is_some_and(|tracks| tracks.iter().any(|track| track["type"] != 2))
}

fn export_draft(spec: &ExportRequest, rate: Option<u32>) -> ExportDraft {
    let format = match (spec.format, spec.depth) {
        (RequestedFormat::Wav, ExportDepth::Float32) => ExportFormat::WavF32,
        (RequestedFormat::Wav, ExportDepth::Pcm16) => ExportFormat::Wav16,
        (RequestedFormat::Wav, ExportDepth::Pcm24) => ExportFormat::Wav24,
        (RequestedFormat::Flac, ExportDepth::Pcm16) => ExportFormat::Flac16,
        (RequestedFormat::Flac, _) => ExportFormat::Flac24,
        (RequestedFormat::Mp3, _) => ExportFormat::Mp3,
    };
    ExportDraft {
        options: ExportOptions {
            format,
            sample_rate: match rate {
                Some(0) | None => 48_000,
                Some(hz) if format == ExportFormat::Mp3 && !matches!(hz, 44_100 | 48_000) => 48_000,
                Some(hz) => hz,
            },
            mp3_bitrate_kbps: spec.bitrate_kbps,
            ..Default::default()
        },
        beats: Some((spec.start_beat, spec.start_beat + spec.total_beats)),
        mode: match spec.kind {
            ExportKind::Master => ExportMode::Mix,
            ExportKind::Stems => ExportMode::Stems,
        },
        stems_folder: spec.suggested_name.clone(),
    }
}

impl Desktop {
    pub(super) fn stop_mcp(&mut self) {
        if self.mcp.server.is_some() {
            crate::daily_log::info("MCP server stopped");
        }
        {
            self.scripts.clear_host_tools();
            self.scripts.clear_mcp_publication();
            self.scripts.clear_mcp_source_share();
            self.scripts.revoke_mcp_draft();
            self.mcp.scripts = Default::default();
        }
        self.device_editor.revoke_mcp_device_draft();
        self.device_editor.cancel_mcp_parameters();
        self.revoke_mcp_recording();
        self.revoke_mcp_scene_capture();
        self.browser.clear_mcp_sample_folders();
        self.analysis.clear_mcp();
        self.mosaic_import.revoke();
        self.downloads.clear_mcp();
        if self.mcp.host.writing.is_some()
            && let Some(job) = &self.export
        {
            job.cancel();
        }
        self.playback.withdraw_session_requests();
        self.playback.observe_mcp_meters(false);
        self.playback.withdraw_mcp_device_action();
        self.playback.allow_external_midi(None);
        self.settings.revert_mcp_theme();
        self.mcp.host.preview.stop(&mut self.playback);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.midi_monitor.reset_mcp();
        self.mcp.host = Grants::default();
        self.mcp.allow_transport = false;
        self.mcp.server = None;
    }

    fn sync_mcp_midi_view(&mut self) {
        let Some(server) = &mut self.mcp.server else {
            return;
        };
        let Some(workspace) = &self.workspace else {
            self.mcp.host.midi = midi::Grants::default();
            self.playback.allow_external_midi(None);
            server.set_midi_route_view(None);
            return;
        };
        self.mcp.host.midi.sync(
            workspace.session.stamp().generation,
            &self.settings.current,
            server.has_toolset("arrangement"),
            self.playback.playing || self.playback.preparing,
            self.playback.external_midi_failed(),
        );
        self.playback
            .allow_external_midi(self.mcp.host.midi.playback_ports());
        let idle = !self.recording.busy() && self.modal.is_none() && self.after_export.is_none();
        let midi_view = self
            .mcp
            .host
            .midi
            .view(&self.settings.selected_midi_sources(), idle);
        server.set_midi_route_view_and_scripts(midi_view, self.mcp.host.midi.script_access(idle));
        server.set_midi_output_drops(if self.mcp.host.midi.sharing {
            self.playback.midi_output_drops(&workspace.session)
        } else {
            Default::default()
        });
    }

    pub(super) fn sync_script_views(&mut self) {
        self.scripts.sync_multisample_destination(
            self.mcp
                .server
                .as_ref()
                .filter(|server| {
                    server.has_toolset("instruments") && self.script_confirmation_allowed()
                })
                .and_then(|_| self.mcp.host.mosaic.save_destination()),
        );
        self.scripts.sync_theme_catalog(&self.settings);
        self.device_editor
            .clear_stale_device_draft(self.workspace.as_ref().map(|w| w.session.stamp()));
        // A grant can be withdrawn during drawing, after this frame's MCP poll.
        self.sync_mcp_midi_view();
        if let Some(server) = &mut self.mcp.server {
            let stamp = self
                .workspace
                .as_ref()
                .map(|workspace| workspace.session.stamp());
            if let Some(stamp) = stamp
                && self.scripts.has_multisample_selection()
                && self
                    .analysis
                    .sync_sample_loads(server, stamp, self.browser.shares_sample_folders())
                    .is_err()
            {
                let _ = server.set_sample_load_publication(stamp, false, &[]);
            }
            let project = stamp.map(|stamp| stamp.generation);
            self.mcp.host.sync_script_plugin_edits(server, project);
            // Revoking a worker does not change the document stamp.
            self.mcp.host.sync_automation_tools(
                server,
                &self.playback,
                self.workspace.as_ref().map(|workspace| &workspace.session),
            );
            self.mcp
                .host
                .presets
                .refresh_script_catalog(server, &self.browser);
            self.mcp.host.presets.sync_script_edits(
                server,
                &self.browser,
                project.filter(|generation| {
                    self.mcp.host.script_catalogs
                        && Some(*generation) == self.mcp.host.script_project
                }),
            );
            self.mcp.host.appearance.sync_view(server, &self.settings);
        }
    }

    pub(super) fn sync_mcp_grants(&mut self) -> io::Result<()> {
        if let Some(server) = &mut self.mcp.server {
            let project = self
                .workspace
                .as_ref()
                .map(|workspace| workspace.session.stamp().generation);
            if self.mcp.host.script_project != project {
                self.mcp.host.appearance.revoke_live_preview(server);
                self.mcp.host.script_project = project;
                server.set_midi_route_view(None);
                self.mcp.host.script_drafts = false;
                self.mcp.host.script_catalogs = false;
                self.mcp.host.script_plugin_edits = false;
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                {
                    self.mcp.host.controllers.scripts = false;
                    server.share_controllers_with_scripts(None);
                }
            }
            server.share_catalogs_with_scripts(project.filter(|_| self.mcp.host.script_catalogs));
            self.mcp.host.sync_script_plugin_edits(server, project);
            self.mcp.host.mixer.sync(
                server,
                &mut self.playback,
                &self.recording,
                &self.settings.current,
                self.workspace.as_ref().map(|workspace| &workspace.session),
            )?;
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.sync_mcp_controllers();
        if !self.mcp.host.launch {
            self.playback.withdraw_session_requests();
        }
        if !self.mcp.host.device_actions {
            self.playback.withdraw_mcp_device_action();
        }
        if !self.mcp.host.allow_recorder {
            self.revoke_mcp_recording();
            self.revoke_mcp_scene_capture();
            if let Some(workspace) = &self.workspace {
                self.mcp.host.recorder.revoke(workspace.session.stamp());
            }
        }
        self.sync_mcp_midi_view();
        let (Some(server), Some(workspace)) = (&mut self.mcp.server, &self.workspace) else {
            return Ok(());
        };
        let session = &workspace.session;
        self.browser.sync_mcp_sample_folders(server)?;
        self.analysis.sync_mcp(server)?;
        self.analysis
            .sync_analysis_requests(server, session.stamp());
        self.analysis.sync_sample_loads(
            server,
            session.stamp(),
            self.browser.shares_sample_folders(),
        )?;
        self.mosaic_import.sync(server, session.stamp())?;
        self.downloads.sync_mcp(server, session.stamp())?;
        self.mcp.host.sync(
            server,
            &self.playback,
            &self.recording,
            session,
            history::Saves {
                record: self.settings.current.record_version_history,
                in_place: history::saves_in_place(workspace),
            },
        )?;
        self.mcp.host.appearance.sync(server, &mut self.settings);
        self.mcp.host.preview.sync(
            server,
            &self.analysis,
            &mut self.playback,
            session.stamp(),
            self.recording.busy(),
        )?;
        self.mcp.host.presets.sync(server, &self.browser);
        self.mcp.host.presets.sync_script_edits(
            server,
            &self.browser,
            self.mcp
                .host
                .script_project
                .filter(|_| self.mcp.host.script_catalogs),
        );
        self.mcp.host.mosaic.sync(server, session.stamp())?;
        {
            let drafts = self.mcp.host.script_drafts && server.has_toolset("scripting");
            server.set_script_drafts_enabled(drafts);
            self.device_editor
                .clear_stale_device_draft(Some(session.stamp()));
            self.scripts.clear_stale_draft(session.stamp());
            if !drafts {
                self.scripts.revoke_mcp_draft();
                self.device_editor.revoke_mcp_device_draft();
            }
            self.mcp
                .host
                .javascript_checks
                .sync(drafts, &mut self.scripts, session);
            self.mcp.scripts.sync_drafts(server, &self.scripts)?;
        }
        self.mcp.host.plugins.sync(
            server,
            &self.device_editor,
            session,
            &self.playback,
            &self.settings.current.plugin_visibility,
        );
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
            HostAction::Controller(_) => {
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                self.route_mcp_controller(ctx, request);
                #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
                request.finish(Err(HostRequestError::Unavailable), stamp);
            }
            HostAction::Downloads(_) => self.downloads.submit_mcp(request, stamp, ctx),
            HostAction::Session(action) => {
                let action = *action;
                if recorder::allows_playback(&self.recording, &workspace.session, action) {
                    if self.playback.submit_session(&workspace.session, request)
                        && (self.recording.only_writing_slot_takes()
                            || !self.recording.busy() && self.recording.holds_transport())
                    {
                        // The take has ended. It is being written, or is saved but still
                        // waiting to launch.
                        self.stop_session_landing(action);
                    }
                } else if self.mcp.host.allow_recorder
                    && self.recording.slot_indicator().is_some()
                    && recorder::recording_stop(action).is_some()
                {
                    self.submit_recording_review(request, stamp);
                } else {
                    request.finish(Err(HostRequestError::Unavailable), stamp);
                }
            }
            HostAction::DeviceAction(_) if self.mcp.host.device_actions => self
                .playback
                .submit_device_action(&workspace.session, request),
            HostAction::DeviceAction(_) => request.finish(Err(HostRequestError::Denied), stamp),
            HostAction::Recorder(_) => self.submit_recording_review(request, stamp),
            HostAction::Appearance(_) | HostAction::Theme(_) => {
                let scene = self.mcp.host.appearance.preview_scene(self, ctx, &request);
                self.mcp
                    .host
                    .appearance
                    .submit(request, stamp, scene, &self.settings)
            }
            HostAction::Analysis(_) => self
                .analysis
                .submit_mcp_analysis(request, &workspace.session),
            HostAction::SampleLoad(_) => self.mcp.host.samples.submit(
                request,
                samples::Shared::new(&self.analysis, &self.browser),
                &workspace.session,
            ),
            HostAction::FilePreview(_) | HostAction::RhythmAudition(_) => self
                .mcp
                .host
                .preview
                .submit(request, &mut self.playback, stamp),
            HostAction::Multisample(_) => {
                self.mcp
                    .host
                    .multisample
                    .submit(request, &workspace.session);
            }
            HostAction::MosaicImport(_) => self.mosaic_import.submit(request, stamp),
            HostAction::FactoryKit(_) => self.mcp.host.factory_kits.submit(request, stamp),
            HostAction::ProjectHistory(_) => self.mcp.host.history.submit(request, stamp),
            HostAction::MosaicPack(_) => self.mcp.host.mosaic.submit(request, stamp),
            HostAction::SavePreset(_) => self.mcp.host.presets.submit(request, &workspace.session),
            HostAction::ScriptDraft(_) => {
                {
                    if self.mcp.host.script_drafts {
                        if matches!(
                            request.action(),
                            HostAction::ScriptDraft(ndms_mcp::ScriptDraft::JavaScript { .. })
                        ) {
                            self.mcp.host.javascript_checks.submit(request, stamp, ctx);
                            return;
                        }
                        let outcome = script_tools::stage(
                            &mut self.scripts,
                            &mut self.device_editor,
                            &workspace.session,
                            request.action(),
                        );
                        request.finish(Ok(outcome), stamp);
                        return;
                    }
                }
                request.finish(Err(HostRequestError::Denied), stamp);
            }
            HostAction::PluginParameters(_) => {
                if self.mcp_plugin_busy(stamp) {
                    request.finish(Err(HostRequestError::Unavailable), stamp);
                } else {
                    self.device_editor
                        .start_mcp_parameters(request, &workspace.session);
                }
            }
            HostAction::PluginEditor(_) => self.mcp.host.plugins.submit(request, stamp),
            // Nothing to write, so nothing to approve (AudioExporter.cs:89-123).
            HostAction::Export(spec)
                if spec.kind == ExportKind::Stems && !has_stems(workspace.session.document()) =>
            {
                request.finish(Ok(HostOutcome::ExportedStems { count: 0 }), stamp);
            }
            HostAction::Export(_) if self.mcp.host.pending.is_none() && self.export.is_none() => {
                self.mcp.host.pending = Some(request);
            }
            HostAction::Export(_) => request.finish(Err(HostRequestError::Unavailable), stamp),
        }
    }

    fn mcp_plugin_busy(&self, stamp: ndms_session::Stamp) -> bool {
        self.recording.busy()
            || self.modal.is_some()
            || self.after_export.is_some()
            || self.export.is_some()
            || self.freeze.is_some()
            || self.pending_project_save.is_some()
            || self.parameter_recording.pending(stamp)
            || self.tempo_recording.transport_drag_pending()
            || self.playback.playing && self.tempo_recording.write_armed()
    }

    pub(super) fn mcp_reviews(&mut self, ctx: &Context) {
        if self.device_editor.pending_mcp_parameters()
            && let Some(workspace) = self.workspace.as_ref()
        {
            // Sharing and processing consent can change in the UI after this frame's MCP tick.
            let busy = self.mcp_plugin_busy(workspace.session.stamp());
            if let Some(server) = &mut self.mcp.server {
                self.mcp.host.plugins.sync(
                    server,
                    &self.device_editor,
                    &workspace.session,
                    &self.playback,
                    &self.settings.current.plugin_visibility,
                );
            }
            if let Some(workspace) = &mut self.workspace
                && self
                    .device_editor
                    .poll_mcp_parameters(&mut workspace.session, busy || self.mcp.server.is_none())
            {
                self.revision_changed(ctx);
            }
        }
        if self.scripts.take_generated_multisample() {
            self.mcp.host.mosaic.refresh_generated(ctx);
        }
        if self.pending_project_save.is_some() || self.review_mcp_history(ctx) {
            return;
        }
        let take = self.mcp.host.recorder.current_take(self);
        let Some(workspace) = self
            .workspace
            .as_mut()
            .filter(|_| self.mcp.server.is_some())
        else {
            return;
        };
        let stamp = workspace.session.stamp();
        if self.mcp.host.plugins.review(
            ctx,
            &workspace.session,
            &mut self.device_editor,
            self.recording.busy() || self.modal.is_some() || self.after_export.is_some(),
        ) {
            return;
        }
        if self.mcp.host.presets.show(
            ctx,
            &workspace.session,
            &mut self.browser,
            !self.recording.busy() && self.modal.is_none() && self.after_export.is_none(),
            || self.device_editor.browser_plugin_catalog(stamp.generation),
        ) {
            return;
        }
        {
            let (shown, changed) = self.mcp.host.mosaic.show(
                ctx,
                &mut workspace.session,
                self.recording.busy() || self.modal.is_some() || self.after_export.is_some(),
            );
            if shown {
                if changed {
                    self.revision_changed(ctx);
                }
                return;
            }
        }
        let (shown, approved) = self.mcp.host.recorder.show(ctx, &workspace.session, take);
        if shown {
            if let Some(request) = approved {
                if let HostAction::Session(action) = *request.action() {
                    if self.playback.submit_session(&workspace.session, request) {
                        self.stop_session_landing(action);
                    }
                } else if matches!(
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
        let (showed, changed) =
            self.mcp
                .host
                .factory_kits
                .show(ctx, &mut workspace.session, self.recording.busy());
        if showed {
            if changed {
                self.revision_changed(ctx);
            }
            return;
        }
        let (showed, changed) = self.mcp.host.samples.show(
            ctx,
            samples::Shared::new(&self.analysis, &self.browser),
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
        if self.mcp.host.preview.show(
            ctx,
            &self.analysis,
            &mut self.playback,
            &workspace.session,
            self.recording.busy(),
        ) {
            return;
        }
        let (showed, changed) = self.mcp.host.multisample.show(
            ctx,
            samples::Shared::new(&self.analysis, &self.browser),
            &mut workspace.session,
            self.recording.busy(),
            &mut self.mcp.host.mosaic,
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
        let draft = export_draft(spec, self.playback.active_render_sample_rate());
        let modal = egui::Modal::new("mcp-export-approval".into()).show(ctx, |ui| {
            ui.set_width(390.0);
            ui.heading(loc("Review local MCP export"));
            ui.label(format!("Project · {}", workspace.title()));
            if draft.mode == ExportMode::Mix {
                ui.label(format!(
                    "Suggested file · {}.{}",
                    spec.mix_title(),
                    draft.options.format.extension()
                ));
            }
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
            ui.small(loc(
                "The client only receives a receipt or a file count. It cannot choose a path.",
            ));
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(loc("Decline")).clicked() {
                    return Some(false);
                }
                ui.button(loc("Choose destination…"))
                    .clicked()
                    .then_some(true)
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
