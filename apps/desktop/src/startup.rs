// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::PathBuf,
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::SystemTime,
};

use eframe::egui::Context;
use ndms_history::HistoryError;
use ndms_project::{ProjectDocument, ProjectError};

use crate::{files, settings::Language, window_chrome, workspace_ui::RecentProject};

mod art;

pub(crate) struct Project {
    pub(crate) path: PathBuf,
    pub(crate) contents: Result<(ProjectDocument, Result<(), HistoryError>), ProjectError>,
}

impl Project {
    pub(crate) fn read(path: PathBuf) -> Self {
        let contents = ProjectDocument::open(&path).map(|document| {
            let history = ndms_history::read_history(&path).map(|_| ());
            (document, history)
        });
        Self { path, contents }
    }
}

pub(crate) struct Prepared {
    pub(crate) recent: Vec<RecentProject>,
    pub(crate) project: Option<Project>,
}

impl Prepared {
    pub(crate) fn read(recent: Vec<PathBuf>, path: Option<PathBuf>) -> Self {
        Self {
            recent: recent.into_iter().map(RecentProject::new).collect(),
            project: path.map(files::bundle_from_path).map(Project::read),
        }
    }
}

pub(crate) struct Launch {
    prepared: Receiver<Prepared>,
    pub(crate) state_root: Option<PathBuf>,
    art: art::Art,
}

impl Launch {
    pub(crate) fn start(
        ctx: &Context,
        recent: Vec<PathBuf>,
        path: Option<PathBuf>,
        state_root: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let (send, prepared) = mpsc::channel();
        let context = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-startup".into())
            .spawn(move || {
                let _ = send.send(Prepared::read(recent, path));
                drop(send);
                context.request_repaint();
            })?;
        Ok(Self {
            prepared,
            state_root,
            art: art::Art::new(
                crate::workspace_ui::help::VERSION,
                local_month_day(SystemTime::now()),
            ),
        })
    }

    pub(crate) fn poll(&self) -> Option<Result<Prepared, TryRecvError>> {
        match self.prepared.try_recv() {
            Err(TryRecvError::Empty) => None,
            result => Some(result),
        }
    }

    pub(crate) fn show(&self, ctx: &Context, language: Language, title: &str) {
        window_chrome::MAIN_CHROME.show(ctx, title, title, language, || {
            window_chrome::mac_zoom(ctx);
        });
        art::show(ctx, language, &self.art);
    }
}

pub(crate) fn restart_command(
    exe: PathBuf,
    project: Option<PathBuf>,
    cli_safe_graphics: bool,
    settings: crate::settings::Restart,
) -> Command {
    let mut command = Command::new(exe);
    match settings {
        crate::settings::Restart::Language if cli_safe_graphics => {
            command.arg("--safe-graphics");
        }
        crate::settings::Restart::Graphics => {
            command.env_remove("NDMS_SAFE_GRAPHICS");
        }
        crate::settings::Restart::Language => {}
    }
    if let Some(project) = project {
        command.arg("--").arg(project);
    }
    command
}

fn local_month_day(now: SystemTime) -> Option<(u8, u8)> {
    // shortcut: reuse the history date format, switch to a typed local date API if both formats evolve.
    let date = ndms_history::format_project_modified_date(now)?;
    let mut parts = date.split('/');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests;
