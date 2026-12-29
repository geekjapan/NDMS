// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's MainWindow.Recovery.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, ViewportCommand};

use crate::{Desktop, ExportError, Transition};

#[cfg(test)]
mod tests;

const LIMIT: Duration = Duration::from_secs(2);
/// The last snapshot holds edits that nothing else has. A slow disk gets the time to write
/// it, and only one that has stopped answering ends the wait.
const SNAPSHOT_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(16);

type Outcome = Result<(), &'static str>;

struct Pending {
    name: &'static str,
    /// The end of this job's own wait, in place of the shared one.
    deadline: Option<Instant>,
    poll: Box<dyn FnMut() -> Option<Outcome>>,
}

#[derive(Default)]
pub(crate) struct Shutdown {
    deadline: Option<Instant>,
    pending: Vec<Pending>,
    failures: Failures,
}

#[derive(Default)]
struct Failures {
    root: Option<PathBuf>,
    file: Option<File>,
    unresolved: HashMap<&'static str, &'static str>,
}

impl Failures {
    fn record(&mut self, name: &'static str, reason: &'static str) {
        if self.unresolved.insert(name, reason) == Some(reason) {
            return;
        }
        let entry = format!("{} {name}: {reason}", chrono::Utc::now().to_rfc3339());
        eprintln!("NDMS shutdown: {entry}");
        if let Some(root) = &self.root
            && let Err(error) = Self::append(root, &mut self.file, &entry)
        {
            eprintln!("Could not record shutdown failure: {error}");
        }
    }

    fn append(root: &Path, file: &mut Option<File>, entry: &str) -> io::Result<()> {
        if file.is_none() {
            let logs = root.join(crate::settings::storage::LOGS);
            if !root.symlink_metadata()?.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            match std::fs::create_dir(&logs) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ if !logs.symlink_metadata()?.is_dir() => {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
                _ => {}
            }
            let log = tempfile::Builder::new()
                .prefix("shutdown-")
                .suffix(".log")
                .tempfile_in(logs)?;
            *file = Some(log.keep()?.0);
        }
        let log = file.as_mut().expect("opened log");
        writeln!(log, "{entry}")?;
        log.sync_data()
    }
}

pub(crate) fn received<T, E>(
    receiver: &Receiver<Result<T, E>>,
    cancelled: impl FnOnce(&E) -> bool,
) -> Option<Outcome> {
    match receiver.try_recv() {
        Ok(Ok(_)) => Some(Ok(())),
        Ok(Err(error)) if cancelled(&error) => Some(Ok(())),
        Ok(Err(_)) => Some(Err("failed")),
        Err(TryRecvError::Disconnected) => Some(Err("worker disconnected")),
        Err(TryRecvError::Empty) => None,
    }
}

impl Shutdown {
    pub(super) fn new(root: Option<&Path>) -> Self {
        let mut shutdown = Self::default();
        shutdown.failures.root = root.map(Path::to_owned);
        shutdown
    }

    pub(super) fn failed(&mut self, name: &'static str) {
        self.failures.record(name, "failed");
    }

    pub(super) fn resolved(&mut self, name: &'static str) {
        self.failures.unresolved.remove(name);
    }

    pub(crate) fn watch(
        &mut self,
        name: &'static str,
        poll: impl FnMut() -> Option<Outcome> + 'static,
    ) {
        self.pending.push(Pending {
            name,
            deadline: None,
            poll: Box::new(poll),
        });
    }

    pub(crate) fn join<T: 'static>(
        &mut self,
        name: &'static str,
        handle: JoinHandle<T>,
        finish: impl Fn(T) -> Outcome + 'static,
    ) {
        let mut handle = Some(handle);
        self.watch(name, move || {
            if !handle.as_ref()?.is_finished() {
                return None;
            }
            Some(
                handle
                    .take()?
                    .join()
                    .map_err(|_| "worker panicked")
                    .and_then(&finish),
            )
        });
    }

    fn stop_in_background(&mut self, name: &'static str, work: impl FnOnce() + Send + 'static) {
        match thread::Builder::new()
            .name(format!("ndms-stop-{name}"))
            .spawn(work)
        {
            Ok(handle) => self.join(name, handle, |()| Ok(())),
            Err(_) => self.failures.record(name, "could not start cleanup"),
        }
    }

    fn poll(&mut self, now: Instant) -> bool {
        self.pending.retain_mut(|job| {
            let expired = job
                .deadline
                .or(self.deadline)
                .is_some_and(|deadline| now >= deadline);
            match (job.poll)() {
                None if !expired => return true,
                None => self.failures.record(job.name, "timed out"),
                Some(Err(reason)) => self.failures.record(job.name, reason),
                Some(Ok(())) => {}
            }
            false
        });
        self.pending.is_empty()
    }
}

impl Transition {
    pub(super) fn quits(&self) -> bool {
        matches!(self, Self::Quit | Self::RestartSettings(_))
    }
}

impl Desktop {
    pub(super) fn autosave_result(
        &mut self,
        result: Result<bool, ndms_history::HistoryError>,
        task: &str,
    ) {
        match result {
            Ok(_) => self.shutdown.resolved("autosave"),
            Err(error) => {
                self.shutdown.failed("autosave");
                self.error(task, error);
            }
        }
    }

    fn stop_work(&mut self) {
        if self.shutdown.deadline.is_some() {
            return;
        }
        self.shutdown.deadline = Some(Instant::now() + LIMIT);
        if let Some(export) = self.export.take() {
            export.cancel();
            self.shutdown.watch("audio export", move || {
                export.poll().map(|result| match result {
                    Ok(_) | Err(ExportError::Cancelled) => Ok(()),
                    Err(_) => Err("failed"),
                })
            });
        }
        if let Some(pending) = self.consolidation.take() {
            self.shutdown.watch("clip consolidation", move || {
                received(&pending.result, |_| false)
            });
        }
        if let Some(job) = self.freeze.take() {
            job.shutdown(&mut self.shutdown);
        }
        if let Some(import) = self.midi_drop.take() {
            import.shutdown(&mut self.shutdown);
        }
        self.settings.updates.shutdown(&mut self.shutdown);
        self.analysis.shutdown(&mut self.shutdown);
        self.browser.shutdown(&mut self.shutdown);
        let server = self.mcp.server.take();
        self.stop_mcp();
        self.suspend_remote();
        if let Some(server) = server {
            self.shutdown
                .stop_in_background("MCP", move || drop(server));
        }
        if self.remote.running() {
            let mut remote = std::mem::take(&mut self.remote);
            self.shutdown
                .stop_in_background("remote", move || remote.stop());
        }
        self.remote_clock = None;
        self.assistant.reset();
        self.scripts.shutdown(&mut self.shutdown);
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            self.pending_binary = None;
        }
        self.playback.replace_project();
    }

    pub(super) fn approve_exit(&mut self, ctx: &Context) {
        self.exit_approved = true;
        self.stop_work();
        if self.shutdown.poll(Instant::now()) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
    }

    pub(super) fn poll_shutdown(&mut self, ctx: &Context) {
        if self.shutdown.pending.is_empty() {
            return;
        }
        if self.shutdown.poll(Instant::now()) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let language = self.settings.preview().translation();
        let label = if language.uses_japanese() {
            "終了処理を待っています…"
        } else {
            language.text("Finishing background work…")
        };
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.centered_and_justified(|ui| ui.label(label));
        });
        ctx.request_repaint_after(POLL);
    }

    pub(super) fn finish_shutdown(&mut self) {
        // Closing the Scripts panel drops its drafts, so the snapshot has to hold them first.
        if !self.exit_approved
            && let Some(workspace) = &mut self.workspace
        {
            let _ = self.scripts.keep_drafts(&mut workspace.session);
        }
        self.stop_work();
        if !self.exit_approved
            && self.recovery_offer.is_none()
            && let Some(workspace) = &self.workspace
            && workspace.session.is_dirty()
            && let Some(mut recovery) = self.recovery.take()
        {
            let document = workspace.session.document().clone();
            let origin = workspace.path().map(Path::to_owned);
            let write = thread::Builder::new()
                .name("ndms-final-snapshot".into())
                .spawn(move || recovery.autosave(&document, origin.as_deref()));
            match write {
                Ok(handle) => {
                    self.shutdown.join("final autosave", handle, |result| {
                        result.map(|_| ()).map_err(|_| "failed")
                    });
                    if let Some(job) = self.shutdown.pending.last_mut() {
                        job.deadline = Some(Instant::now() + SNAPSHOT_LIMIT);
                    }
                }
                Err(_) => self.shutdown.failed("final autosave"),
            }
        }
        while !self.shutdown.poll(Instant::now()) {
            thread::sleep(Duration::from_millis(5));
        }
        if self.exit_approved
            && self.recovery_offer.is_none()
            && self.shutdown.failures.unresolved.is_empty()
            && let Some(recovery) = self.recovery.take()
            && recovery.end_clean().is_err()
        {
            self.shutdown.failed("clean recovery close");
        }
        if let Some(ready) = self.settings.updates.take_ready() {
            if self.exit_approved
                && self.recovery_offer.is_none()
                && self.shutdown.failures.unresolved.is_empty()
            {
                self.restart
                    .borrow_mut()
                    .get_or_insert_with(Default::default)
                    .update = Some(ready);
            } else {
                self.restart.take();
            }
        }
    }
}
