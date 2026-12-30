// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::OnceCell,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use chrono::Datelike;
use eframe::egui::Context;
use ndms_history::HistoryError;
use ndms_project::{ProjectDocument, ProjectError};

use crate::{files, settings::Language, window_chrome, workspace_ui::RecentProjects};

mod art;
pub(crate) mod unfinished;

pub(crate) struct Project {
    pub(crate) path: PathBuf,
    pub(crate) contents: Result<Opened, ProjectError>,
    /// A save that stopped here before, ended just now.
    pub(crate) unfinished: Option<unfinished::Found>,
}

pub(crate) struct Opened {
    pub(crate) document: ProjectDocument,
    /// Lets Save write back here while nobody else changes the project.
    pub(crate) working_copy: Option<ndms_history::WorkingCopy>,
    pub(crate) history: Result<(), HistoryError>,
}

impl Project {
    pub(crate) fn read(path: PathBuf) -> Self {
        let unfinished = unfinished::restore(&path);
        if let Ok((document, copy)) = path
            .canonicalize()
            .map_err(drop)
            .and_then(|path| ndms_history::WorkingCopy::open(&path).map_err(drop))
        {
            return Self {
                path,
                contents: Ok(Opened {
                    document,
                    working_copy: Some(copy),
                    history: Ok(()),
                }),
                unfinished,
            };
        }
        let contents = ProjectDocument::open(&path).map(|document| Opened {
            document,
            working_copy: None,
            history: ndms_history::read_history(&path).map(|_| ()),
        });
        Self {
            path,
            contents,
            unfinished,
        }
    }
}

pub(crate) struct Prepared {
    pub(crate) recent: RecentProjects,
    pub(crate) project: Option<Project>,
    /// Saves of other projects that stopped before, ended just now.
    pub(crate) unfinished: Vec<unfinished::Found>,
}

impl Prepared {
    pub(crate) fn read(
        recent: Vec<PathBuf>,
        path: Option<PathBuf>,
        state_root: Option<&Path>,
    ) -> Self {
        // A stopped save may have left a project without its folder, so this comes first.
        let project = path.map(files::bundle_from_path).map(Project::read);
        let mut unfinished = state_root.map_or_else(Vec::new, unfinished::restore_named);
        unfinished.extend(recent.iter().filter_map(|path| unfinished::restore(path)));
        Self {
            recent: RecentProjects::read(recent),
            project,
            unfinished,
        }
    }
}

pub(crate) struct Launch {
    prepared: Receiver<Prepared>,
    pub(crate) recent: Vec<PathBuf>,
    pub(crate) state_root: Option<PathBuf>,
    art: OnceCell<art::Art>,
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
        let saved = recent.clone();
        let root = state_root.clone();
        std::thread::Builder::new()
            .name("ndms-startup".into())
            .spawn(move || {
                let _ = send.send(Prepared::read(recent, path, root.as_deref()));
                drop(send);
                context.request_repaint();
            })?;
        Ok(Self {
            prepared,
            recent: saved,
            state_root,
            art: OnceCell::new(),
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
        let art = self.art.get_or_init(|| {
            let today = chrono::Local::now();
            art::Art::new(
                crate::workspace_ui::help::VERSION,
                (today.month(), today.day()),
            )
        });
        art::show(ctx, language, art);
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
        crate::settings::Restart::Language | crate::settings::Restart::Update => {
            if settings == crate::settings::Restart::Language {
                command.env_remove("NOTA_UI_LANGUAGE");
            }
            if cli_safe_graphics {
                command.arg("--safe-graphics");
            }
        }
        crate::settings::Restart::Graphics => {
            command
                .env_remove("NDMS_SAFE_GRAPHICS")
                .env_remove("NOTA_SAFE_GRAPHICS");
        }
    }
    if let Some(project) = project {
        command.arg("--").arg(project);
    }
    command
}

#[cfg(test)]
mod tests;
