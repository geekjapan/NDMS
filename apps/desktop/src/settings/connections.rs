// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

mod github;
mod submission;
#[cfg(test)]
mod tests;
pub(crate) mod vault;

use super::Translation;
use crate::settings::loc;
use eframe::egui;
use github::Http;
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    time::Duration,
};
use submission::Submission;

pub(crate) struct Token(String);

impl Token {
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    pub(crate) fn parse(value: String) -> Result<Self, Error> {
        if value.is_empty() || value.len() > 1024 || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Failed);
        }
        Ok(Self(value))
    }
}

struct Account {
    login: String,
    token: Token,
}

pub(crate) trait Vault: Send + Sync {
    fn load(&self) -> Result<Option<Token>, Error>;
    fn save(&self, token: &Token) -> bool;
    fn forget(&self) -> bool;
}

struct Client {
    id: String,
    http: Arc<dyn Http>,
    vault: Option<Arc<dyn Vault>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Failed,
    Cancelled,
    Incomplete,
    Status(u16),
    NoSavedAccount,
    StoreUnreadable,
    ForgetFailed,
    InvalidTheme,
    SubmissionFailed,
}

enum Stage {
    Starting,
    Code(String),
    Restoring { asked: bool },
    Saving,
    Forgetting,
    Submitting,
}

/// How far this run has come with the connection saved in an earlier one. Nota keeps the same in
/// `_restore` (GitHubThemeRegistry.Connection.cs:88-116).
#[derive(Default, PartialEq, Eq)]
enum Saved {
    /// Checked when the page opens, again after GitHub could not be reached.
    #[default]
    Unchecked,
    /// The password store refused. It may have asked the user, so only the user tries again.
    Unread,
    /// Restored, gone or never there.
    Settled,
}

impl Stage {
    fn cancellable(&self) -> bool {
        !matches!(self, Self::Saving | Self::Forgetting)
    }
}

enum Outcome {
    Authorized(Account),
    Connected(Account, bool),
    Forgotten,
    Submitted(Submission),
}

enum Message {
    Code(String),
    Done(Result<Outcome, Error>),
}

struct JobContext {
    http: Arc<dyn Http>,
    stop: Receiver<()>,
    sender: Sender<Message>,
    ctx: egui::Context,
}

impl JobContext {
    fn code(&self, code: String) -> Result<(), Error> {
        self.sender
            .send(Message::Code(code))
            .map_err(|_| Error::Cancelled)?;
        self.ctx.request_repaint();
        Ok(())
    }
}

struct Job {
    stage: Stage,
    messages: Receiver<Message>,
    _stop: Sender<()>,
}

impl Drop for Connections {
    fn drop(&mut self) {
        if let Some(job) = &self.job
            && !job.stage.cancellable()
        {
            let _ = job.messages.recv_timeout(Duration::from_secs(5));
        }
    }
}

#[derive(Default)]
pub(super) struct Connections {
    client: Option<Client>,
    saved: Saved,
    /// The page is open and has had its check.
    visited: bool,
    account: Option<(Arc<Account>, bool)>,
    submission: Option<Submission>,
    job: Option<Job>,
    error: Option<Error>,
}

impl Connections {
    pub(super) fn configured() -> Self {
        if cfg!(test) {
            return Self::default();
        }
        let start = std::env::var("NDMS_GITHUB_CLIENT_ID").ok();
        // Another name, so that a developer's own ID does not end up in what they build.
        let build = option_env!("NDMS_BUILD_GITHUB_CLIENT_ID");
        let client = github::client_id(start.as_deref(), build).map(|id| Client {
            http: Arc::new(ndms_network::Network::default()),
            vault: vault::system(format!("github-themes-{id}"), "NDMS (GitHub themes)"),
            id,
        });
        Self {
            client,
            saved: Saved::default(),
            visited: false,
            account: None,
            submission: None,
            job: None,
            error: None,
        }
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        stage: Stage,
        run: impl FnOnce(&JobContext) -> Result<Outcome, Error> + Send + 'static,
    ) {
        let Some(client) = &self.client else { return };
        if self.job.is_some() {
            return;
        }
        self.error = None;
        let (sender, messages) = mpsc::channel();
        let (cancel, stop) = mpsc::channel();
        let work = JobContext {
            http: client.http.clone(),
            stop,
            sender,
            ctx: ctx.clone(),
        };
        self.job = Some(Job {
            stage,
            messages,
            _stop: cancel,
        });
        std::thread::spawn(move || {
            let result = run(&work);
            let _ = work.sender.send(Message::Done(result));
            work.ctx.request_repaint();
        });
    }

    fn vault(&self) -> Option<Arc<dyn Vault>> {
        self.client.as_ref()?.vault.clone()
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let Some(client) = &self.client else { return };
        let id = client.id.clone();
        self.start(ctx, Stage::Starting, move |job| {
            job.authorize(&id).map(Outcome::Authorized)
        });
    }

    fn restore(&mut self, ctx: &egui::Context, asked: bool) {
        let Some(vault) = self.vault() else { return };
        self.start(ctx, Stage::Restoring { asked }, move |job| {
            let token = vault
                .load()
                .map_err(|_| Error::StoreUnreadable)?
                .ok_or(Error::NoSavedAccount)?;
            Ok(Outcome::Connected(job.identify(token)?, true))
        });
    }

    /// Nota does this when Connections opens and when a theme is chosen for submission
    /// (PreferencesWindow.Connections.cs:118,130). Here a chosen theme opens this page.
    fn restore_on_opening(&mut self, ctx: &egui::Context) {
        if std::mem::replace(&mut self.visited, true)
            || self.saved != Saved::Unchecked
            || self.account.is_some()
            || self.job.is_some()
        {
            return;
        }
        // Why a chosen theme was refused has to outlast the check.
        let error = self.error.take_if(|error| *error == Error::InvalidTheme);
        self.restore(ctx, false);
        self.error = error;
    }

    fn disconnect(&mut self, ctx: &egui::Context) {
        let saved = self.account.take().is_some_and(|(_, saved)| saved);
        let settled = std::mem::replace(&mut self.saved, Saved::Settled) == Saved::Settled;
        self.submission = None;
        self.error = None;
        if saved {
            self.forget(ctx);
        } else if !settled {
            self.forget_unchecked(ctx);
        }
    }

    /// The store may still hold a connection from an earlier run, which would come back by itself
    /// at the next start. Nota always deletes it here (GitHubThemeRegistry.Connection.cs:56-63).
    fn forget_unchecked(&mut self, ctx: &egui::Context) {
        let Some(vault) = self.vault() else { return };
        self.start(ctx, Stage::Forgetting, move |_| {
            if matches!(vault.load(), Ok(None)) || vault.forget() {
                Ok(Outcome::Forgotten)
            } else {
                Err(Error::ForgetFailed)
            }
        });
    }

    fn forget(&mut self, ctx: &egui::Context) {
        let Some(vault) = self.vault() else { return };
        self.start(ctx, Stage::Forgetting, move |_| {
            if vault.forget() {
                Ok(Outcome::Forgotten)
            } else {
                Err(Error::ForgetFailed)
            }
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        let result = match job.messages.try_recv() {
            Ok(Message::Code(code)) => {
                job.stage = Stage::Code(code);
                ctx.request_repaint();
                return;
            }
            Ok(Message::Done(result)) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(Error::Failed),
        };
        let restoring = match job.stage {
            Stage::Restoring { asked } => Some(asked),
            _ => None,
        };
        let submitting = matches!(job.stage, Stage::Submitting);
        self.job = None;
        match result {
            Ok(Outcome::Authorized(account)) => {
                if let Some(vault) = self.vault() {
                    self.start(ctx, Stage::Saving, move |_| {
                        let saved = vault.save(&account.token);
                        Ok(Outcome::Connected(account, saved))
                    });
                } else {
                    self.account = Some((Arc::new(account), false));
                }
            }
            Ok(Outcome::Connected(account, saved)) => {
                if restoring.is_some() {
                    self.saved = Saved::Settled;
                }
                self.account = Some((Arc::new(account), saved))
            }
            Ok(Outcome::Forgotten) => {}
            Ok(Outcome::Submitted(receipt)) => self.submission = Some(receipt),
            Err(Error::Status(401)) if restoring.is_some() => {
                self.saved = Saved::Settled;
                self.forget(ctx);
                self.error = Some(Error::Status(401));
            }
            Err(error) if let Some(asked) = restoring => {
                self.saved = match error {
                    Error::NoSavedAccount => Saved::Settled,
                    Error::StoreUnreadable => Saved::Unread,
                    _ => Saved::Unchecked,
                };
                // Nota says nothing about a check the user did not ask for.
                if asked {
                    self.error = Some(error);
                }
            }
            Err(Error::Status(401)) if submitting => {
                self.disconnect(ctx);
                self.error = Some(Error::Status(401));
            }
            Err(_) if submitting => self.error = Some(Error::SubmissionFailed),
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn leave(&mut self) {
        self.visited = false;
        self.cancel();
    }

    fn cancel(&mut self) {
        self.submission = None;
        if self.job.as_ref().is_some_and(|job| job.stage.cancellable()) {
            self.job = None;
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, translation: &Translation) {
        self.poll(ui.ctx());
        let tr = |s: &'static str| translation.text(s);
        ui.strong(loc("GitHub"));
        if self.client.is_none() {
            ui.label(tr("Set NDMS_GITHUB_CLIENT_ID to your OAuth app’s client ID and restart NDMS. Enable Device Flow in the app."));
            ui.add_enabled(false, egui::Button::new(tr("Connect to GitHub")));
            return;
        }
        self.restore_on_opening(ui.ctx());
        if let Some(job) = &self.job {
            match &job.stage {
                Stage::Code(code) => {
                    ui.label(tr("Enter this code on GitHub to approve the connection."));
                    ui.monospace(code);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr("Copy code")).clicked() {
                            ui.ctx().copy_text(code.clone());
                        }
                        ui.hyperlink_to(tr("Open GitHub"), github::DEVICE_PAGE);
                    });
                }
                Stage::Starting => {
                    ui.label(tr("Requesting a code…"));
                }
                Stage::Restoring { .. } => {
                    ui.label(tr("Checking the saved connection…"));
                }
                Stage::Saving => {
                    ui.label(tr("Saving the connection…"));
                }
                Stage::Forgetting => {
                    ui.label(tr("Removing the saved connection…"));
                }
                Stage::Submitting => {
                    ui.label(tr("Submitting the theme…"));
                }
            }
            let cancel = if matches!(job.stage, Stage::Submitting) {
                "Cancel submission"
            } else {
                "Cancel connection"
            };
            if job.stage.cancellable() && ui.button(tr(cancel)).clicked() {
                self.cancel();
            }
            return;
        }
        if let Some(error) = &self.error {
            let text = match error {
                Error::NoSavedAccount => "No saved connection was found.",
                Error::StoreUnreadable => {
                    "Could not read the saved connection from the system password store."
                }
                Error::ForgetFailed => {
                    "Could not remove the saved connection. It may still be available after restart."
                }
                Error::Status(401) => "GitHub rejected the connection. Connect again.",
                Error::Incomplete => "Approval was denied or the code expired.",
                Error::InvalidTheme => "Could not prepare the theme for publication.",
                Error::SubmissionFailed => {
                    "The submission failed. Check the registry and your fork before retrying."
                }
                _ => "GitHub request failed. Try again.",
            };
            ui.label(tr(text));
            if error == &Error::ForgetFailed {
                if ui.button(tr("Retry removal")).clicked() {
                    self.forget(ui.ctx());
                }
                return;
            }
        }
        if let Some((account, saved)) = &self.account {
            ui.label(format!("GitHub · @{}", account.login));
            ui.label(tr(if *saved {
                "Saved in the system password store."
            } else {
                "Connected for this session only. The password store is unavailable or refused the save."
            }));
            if ui.button(tr("Disconnect")).clicked() {
                self.disconnect(ui.ctx());
            } else {
                self.show_submission(ui, translation);
            }
        } else {
            ui.label(tr("GitHub’s public_repo permission allows writes to public repositories. NDMS uses it only for theme submissions you approve."));
            if self.vault().is_some() {
                ui.label(tr("NDMS saves the connection in the system password store. Opening this page checks the saved account with GitHub."));
                // Only after a check that failed or was cancelled.
                if self.saved != Saved::Settled
                    && ui.button(tr("Restore saved connection")).clicked()
                {
                    self.restore(ui.ctx(), true);
                }
            } else {
                ui.label(tr(
                    "No system password store. The connection lasts for this session only.",
                ));
            }
            if ui.button(tr("Connect to GitHub")).clicked() {
                self.connect(ui.ctx());
            }
        }
    }
}
