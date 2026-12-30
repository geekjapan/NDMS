// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use crate::settings::loc;
use ndms_scripts::{HostContinuation, HostStep};

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;

#[derive(Default)]
pub(super) struct Access {
    version: u64,
    names: Vec<&'static str>,
    lease: Arc<()>,
    saved: Option<ndms_mcp::ScriptPluginState>,
}

impl Access {
    fn set(&mut self, version: u64, name: &'static str, enabled: bool) {
        if version != self.version || name == "set_plugin_state" {
            self.saved = None;
        }
        if version != self.version {
            self.names.clear();
            self.version = version;
        }
        self.names.retain(|&current| current != name);
        if enabled {
            self.names.push(name);
        }
        self.lease = Arc::new(());
    }

    fn revoke(&mut self) {
        if !self.names.is_empty() {
            *self = Self::default();
        }
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        server: Option<&McpServer>,
        stamp: Stamp,
        active: Option<&Running>,
    ) {
        // Finishing a scan or package operation republishes the catalog. The
        // already-approved result pass has no host access. Refresh the grants
        // before the next run, without invalidating this receipt mid-frame.
        if active.is_some_and(Running::reading_result) {
            return;
        }
        let (version, names) = server
            .map(|server| server.script_host_tools(stamp))
            .unwrap_or_default();
        if self.version != version || names.is_empty() {
            self.revoke();
        }
        if !names.is_empty() {
            ui.collapsing(loc("Local host permissions"), |ui| {
                ui.label(format!("Confirm each request separately, up to {} per run. Closing Scripts ends access.", ndms_scripts::MAX_HOST_REQUESTS));
                ui.label(loc("The script runs again on its original snapshot with each confirmed result. It may ask for another operation. Stopping leaves completed requests in place."));
                for name in names {
                    let label = match name {
                        "controller_inject" => "Send MIDI to a virtual test port",
                        "controller_sent" => "Read and clear virtual test port feedback",
                        "export_master" => "Request a master export to a new file",
                        "export_stems" => "Request a stem export to a new folder",
                        "convert_audio_to_midi" => "Request local audio to MIDI conversion",
                        "separate_stems" => "Request local stem separation",
                        "install_downloads" => "Request local skill or sample pack installation",
                        "remove_downloads" => "Request removal of managed skills or sample packs",
                        "save_preset" => "Request a new Browser preset",
                        "scan_sample_packs" => "Request Mosaic presets for installed packs",
                        "open_plugin_editor" => "Request opening an approved plug-in editor",
                        "close_plugin_editor" => "Request closing an approved plug-in editor",
                        "set_plugin_state" => "Remember the selected plug-in state for a confirmed restore",
                        _ => continue,
                    };
                    let mut enabled = self.names.contains(&name);
                    if ui.checkbox(&mut enabled, label).changed() {
                        self.set(version, name, enabled);
                    }
                }
            });
        }
    }

    pub(super) fn select_state(
        &mut self,
        saved: ndms_mcp::ScriptPluginState,
        run: ScriptRun,
    ) -> Result<ScriptRun, ScriptError> {
        if !self.names.contains(&"set_plugin_state") {
            return Ok(run);
        }
        self.saved = Some(saved);
        run.with_host_tools(&["set_plugin_state"], Arc::downgrade(&self.lease))
    }

    pub(super) fn attach(&self, run: ScriptRun) -> Result<ScriptRun, ScriptError> {
        if self.names.is_empty() {
            return Ok(run);
        }
        let offered = self
            .names
            .iter()
            .copied()
            .filter(|&name| name != "set_plugin_state" || self.saved.is_some())
            .collect::<Vec<_>>();
        run.with_host_tools(&offered, Arc::downgrade(&self.lease))
    }
}

pub(super) fn prompt(ui: &mut Ui, name: &str, args: &Value) -> [&'static str; 2] {
    if matches!(name, "install_downloads" | "remove_downloads") {
        ui.strong(if name == "remove_downloads" {
            "Review removal of managed packages?"
        } else {
            "Review a local package install or update?"
        });
        ui.monospace(args.to_string());
        ui.label(loc(
            "Select each package in the next dialog. Project undo does not cover package changes.",
        ));
        return ["Review packages", "Cancel"];
    }
    if matches!(name, "open_plugin_editor" | "close_plugin_editor") {
        ui.strong(if name == "open_plugin_editor" {
            "Review opening a native plug-in editor?"
        } else {
            "Review closing the plug-in editor without saving?"
        });
        ui.monospace(args.to_string());
        return ["Review editor", "Cancel"];
    }
    if name == "set_plugin_state" {
        ui.strong(loc("Restore the state previously shared for this plug-in?"));
        ui.label(format!(
            "Track {} · device {}. This replaces its saved settings. You can undo the change.",
            args["trackId"], args["deviceIndex"]
        ));
        return ["Restore plug-in state", "Cancel"];
    }
    if name == "save_preset" {
        ui.strong(loc("Review a new Browser preset?"));
        ui.monospace(args.to_string());
        ui.label(loc(
            "Confirm the device in the next dialog. Saving a preset is outside project undo.",
        ));
        return ["Review preset", "Cancel"];
    }
    if name == "scan_sample_packs" {
        ui.strong(loc("Review a scan of the shared Samples folder?"));
        ui.label(loc("After approval, new Mosaic presets are written outside project undo. Existing presets are kept."));
        return ["Review scan", "Cancel"];
    }
    if matches!(name, "export_master" | "export_stems") {
        ui.strong(if name == "export_master" {
            "Review a master export?"
        } else {
            "Review a stem export?"
        });
        ui.label(loc("Choose a new destination in the next dialog. Export stops playback. The script receives only a receipt or file count."));
        ui.monospace(args.to_string());
        return ["Review export", "Cancel"];
    }
    if matches!(name, "convert_audio_to_midi" | "separate_stems") {
        ui.strong(if name == "separate_stems" {
            "Review stem separation?"
        } else {
            "Review audio to MIDI conversion?"
        });
        ui.label(loc("Confirm the source clip in the next dialog. The script receives only track IDs, clip index or note count."));
        ui.monospace(args.to_string());
        return ["Review analysis", "Cancel"];
    }
    ui.strong(format!(
        "Virtual test port · {}",
        args["portName"].as_str().unwrap_or_default()
    ));
    if name == "controller_sent" {
        ui.label(loc("Read and clear all feedback since the last read?"));
        ["Read feedback", "Cancel"]
    } else {
        ui.label(loc(
            "Queue these MIDI messages? Controller mappings can edit the project.",
        ));
        ui.monospace(args["bytes"].as_str().unwrap_or_default());
        ["Send to test port", "Cancel"]
    }
}

type Reply = Box<dyn FnMut() -> Option<Result<(Stamp, Value), String>> + Send>;

enum Phase {
    Owner(Reply, Option<HostContinuation>),
    Result(mpsc::Receiver<Result<HostStep, ScriptError>>),
}

pub(super) struct Running {
    outcome: RunResult,
    run: Box<Pending>,
    phase: Phase,
    completed: usize,
    export: bool,
    lease: Weak<()>,
}

impl Running {
    pub(super) fn reading_result(&self) -> bool {
        matches!(self.phase, Phase::Result(_))
    }

    pub(super) fn cancel(self) -> String {
        self.run.cancel.cancel();
        if self.reading_result() {
            "Host operation completed. Script result cancelled.".into()
        } else if self.completed > 0 {
            "Request cancelled. Earlier operations still apply.".into()
        } else {
            "Script host request cancelled.".into()
        }
    }

    fn poll(
        &mut self,
        stamp: Stamp,
        current: bool,
        ctx: &Context,
    ) -> Option<Result<HostStep, String>> {
        let after_commit =
            |reason: &str| format!("Host operation completed. Script result unavailable. {reason}");
        match &mut self.phase {
            Phase::Owner(reply, next) => {
                let (completed, value) = match reply()? {
                    Ok(receipt) => receipt,
                    Err(error) if self.completed > 0 => {
                        return Some(Err(format!("{error} Earlier operations still apply.")));
                    }
                    Err(error) => return Some(Err(error)),
                };
                if !current || stamp != completed {
                    return Some(Err(after_commit("Permission or project changed.")));
                }
                self.run.stamp = completed;
                let Some(next) = next.take() else {
                    return Some(Ok(HostStep::Complete(
                        value,
                        std::mem::take(&mut self.outcome.log),
                        std::mem::take(&mut self.outcome.warnings),
                    )));
                };
                self.outcome.result = value;
                let (tx, rx) = mpsc::sync_channel(1);
                let receipt = self.outcome.result.clone();
                let ctx = ctx.clone();
                if let Err(error) = std::thread::Builder::new()
                    .name("script-result".into())
                    .spawn(move || {
                        let _ = tx.send(next.resume(receipt));
                        ctx.request_repaint();
                    })
                {
                    return Some(Err(after_commit(&error.to_string())));
                }
                self.phase = Phase::Result(rx);
                None
            }
            Phase::Result(rx) => {
                if !current || stamp != self.run.stamp {
                    return Some(Err(after_commit("Permission or project changed.")));
                }
                match rx.try_recv() {
                    Ok(Ok(step)) => Some(Ok(step)),
                    Ok(Err(error)) => Some(Err(after_commit(&error.to_string()))),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Err(after_commit("Worker stopped.")))
                    }
                }
            }
        }
    }
}

impl ScriptPanel {
    pub(crate) fn exporting(&self) -> bool {
        self.host_job.as_ref().is_some_and(|job| job.export)
    }

    pub(crate) fn clear_host_tools(&mut self) {
        if let Some(review) = self.review.as_mut() {
            review.host_tools.revoke();
        }
        if self
            .confirmation
            .take_if(|c| c.staged.host_request().is_some())
            .is_some()
        {
            self.feedback = Some(Err("Script host permission was withdrawn.".into()));
        }
        if let Some(job) = self.host_job.take() {
            self.feedback = Some(Err(job.cancel()));
        }
    }

    pub(crate) fn poll_host(&mut self, session: &ProjectSession, ctx: &Context) {
        let Some(mut job) = self.host_job.take() else {
            return;
        };
        let stamp = session.stamp();
        let current = job.lease.strong_count() != 0
            && self.review.as_ref().is_some_and(|review| {
                review.bundle.fingerprint() == job.outcome.fingerprint
                    && review
                        .approval
                        .as_ref()
                        .is_some_and(|host| host.is_approved(job.outcome.fingerprint))
                    && review.verify(session).is_ok()
            });
        let result = job.poll(stamp, current, ctx);
        self.feedback = Some(match result {
            Some(Err(error)) => Err(error),
            Some(Ok(HostStep::Review(next))) => match next.at_completion(stamp) {
                Ok(staged) => {
                    self.confirmation = Some(RunConfirmation {
                        id: NEXT_CONFIRMATION.fetch_add(1, Ordering::Relaxed),
                        run: *job.run,
                        staged,
                        version_writer: None,
                        theme: None,
                    });
                    self.feedback = None;
                    ctx.request_repaint();
                    return;
                }
                Err(error) => Err(error.to_string()),
            },
            Some(Ok(HostStep::Complete(value, log, warnings))) => {
                job.outcome.log = log;
                job.outcome.warnings = warnings;
                if !value.is_null() && value != job.outcome.result {
                    if !job.outcome.result.is_null() {
                        job.outcome
                            .log
                            .insert(0, format!("Host result · {}", job.outcome.result));
                        for line in &mut job.outcome.warnings {
                            *line += 1;
                        }
                    }
                    job.outcome.result = value;
                }
                let edited = job.outcome.stamp != stamp;
                job.outcome.stamp = stamp;
                if job.completed == 0 {
                    Ok(Completion::run(job.outcome, edited))
                } else {
                    Ok(Completion {
                        outcome: job.outcome,
                        effect: CompletionEffect::HostSequence,
                    })
                }
            }
            None if current && stamp == job.run.stamp => {
                self.host_job = Some(job);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
            _ => Err("Script permission or project changed.".into()),
        });
        ctx.request_repaint();
    }
}

impl Desktop {
    pub(crate) fn resolve_script_host(
        &mut self,
        action: &ScriptAction,
        ctx: &Context,
        allowed: bool,
    ) -> bool {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return false;
        };
        let Some(RunConfirmation { run, staged, .. }) = self
            .scripts
            .confirmation
            .take_if(|pending| pending.id == id && pending.staged.host_request().is_some())
        else {
            return false;
        };
        let result = (|| -> Result<_, String> {
            if !allowed
                || self.strata_busy()
                || self.parameter_recording_pending()
                || self.settings.is_open()
            {
                return Err("Script stopped because the host is busy.".into());
            }
            self.sync_mcp_grants().map_err(|e| e.to_string())?;
            let workspace = self.workspace.as_mut().ok_or("Project closed.")?;
            let session = &mut workspace.session;
            if action.stamp != session.stamp() || run.stamp != action.stamp {
                return Err("Script stopped because the project changed.".into());
            }
            let review = self.scripts.verified_review(session)?;
            let host = review
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let server = self.mcp.server.as_ref().ok_or("Local host disconnected.")?;
            let (name, args) = staged.host_request().expect("matched host request");
            if name == "set_plugin_state" {
                if self.device_editor.has_plugin_editor()
                    || self.playback.playing
                    || self.recording.busy()
                {
                    return Err(
                        "Stop playback and close the plug-in editor before restoring state.".into(),
                    );
                }
                let saved = review
                    .host_tools
                    .saved
                    .as_ref()
                    .ok_or("Share the selected plug-in state first.")?;
                let args = args.clone();
                let mut outcome = host
                    .authorize_host_request(session, staged, &run.cancel)
                    .map_err(|e| e.to_string())?;
                outcome.stamp = server.restore_script_plugin_state(
                    session,
                    review.host_tools.version,
                    saved,
                    &args,
                )?;
                let edited = action.stamp != outcome.stamp;
                self.scripts.feedback = Some(Ok(Completion::run(outcome, edited)));
                if edited {
                    self.revision_changed(ctx);
                }
                return Ok(None);
            }
            let (request, reply) = server.script_host_request(
                action.stamp,
                review.host_tools.version,
                name,
                args.clone(),
            )?;
            let completed = staged.completed_host_requests();
            let (outcome, next) = host
                .authorize_with_continuation(session, staged, &run.cancel)
                .map_err(|e| e.to_string())?;
            let lease = Arc::downgrade(&review.host_tools.lease);
            self.scripts.host_job = Some(Running {
                outcome,
                run: Box::new(run),
                export: matches!(request.action(), ndms_mcp::HostAction::Export(_)),
                phase: Phase::Owner(reply, next),
                completed,
                lease,
            });
            Ok(Some(request))
        })();
        match result {
            Ok(None) => {}
            Ok(Some(request)) => {
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                let queued_virtual_midi = matches!(
                    request.action(),
                    ndms_mcp::HostAction::Controller(ndms_mcp::ControllerAction::Inject { .. })
                );
                self.route_mcp_request(ctx, request);
                if let Some(workspace) = &self.workspace {
                    self.scripts.poll_host(&workspace.session, ctx);
                }
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                if queued_virtual_midi
                    && self
                        .scripts
                        .host_job
                        .as_ref()
                        .is_some_and(Running::reading_result)
                {
                    self.poll_midi_controller(ctx);
                    if let (Some(job), Some(workspace)) =
                        (&mut self.scripts.host_job, &self.workspace)
                        && workspace.session.stamp().generation == action.stamp.generation
                    {
                        job.run.stamp = workspace.session.stamp();
                    }
                }
            }
            Err(error) => self.scripts.feedback = Some(Err(error)),
        }
        ctx.request_repaint();
        true
    }
}
