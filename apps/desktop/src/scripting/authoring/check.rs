// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{Context, Ui};
use ndms_scripts::{Cancellation, ScriptError, ScriptHost};

use super::Draft;
use crate::scripting::{display_source, installed_worker, spawn_check};
use crate::theme;

pub(super) enum Check {
    Pending(Job),
    Finished(Result<(), String>),
}

pub(super) struct Job {
    result: Receiver<Result<(), ScriptError>>,
    cancel: Cancellation,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Job {
    fn start(ctx: &Context, source: String) -> Result<Self, String> {
        let host = ScriptHost::new(&installed_worker()?).map_err(|e| e.to_string())?;
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let result = spawn_check(ctx, move || {
            host.check_javascript_with_source_diagnostics(source, &worker_cancel)
                .map(drop)
        })?;
        Ok(Self { result, cancel })
    }
}

impl Draft {
    pub(super) fn syntax_check(&mut self, ui: &mut Ui) {
        if let Some(Check::Pending(job)) = &self.check {
            self.check = Some(Check::Finished(match job.result.try_recv() {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => {
                    if let ScriptError::Source(diagnostic) = &error {
                        self.error_line = Some(diagnostic.line.get() as usize);
                    }
                    Err(error.to_string())
                }
                Err(TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label(loc("Checking syntax…"));
                    return;
                }
                Err(TryRecvError::Disconnected) => Err("Syntax check stopped.".into()),
            }));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Check syntax")
                .on_hover_text(loc("Compile without running or saving"))
                .clicked()
            {
                self.error_line = None;
                self.check = Some(match Job::start(ui.ctx(), self.asset.source.clone()) {
                    Ok(job) => Check::Pending(job),
                    Err(error) => Check::Finished(Err(error)),
                });
            }
            if let Some(Check::Finished(result)) = &self.check {
                match result {
                    Ok(()) => ui
                        .colored_label(theme::role("Success"), loc("Syntax checked. Nothing ran.")),
                    Err(error) => ui.colored_label(theme::role("Danger"), display_source(error)),
                };
            }
        });
    }
}
