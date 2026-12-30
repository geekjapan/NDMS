// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::{Context, Event, ViewportId};

use crate::files;

const MAX_RECENT_PROJECTS: usize = 10;

pub(crate) struct RecentProject {
    pub(super) path: PathBuf,
    pub(super) title: String,
    folder: Option<Folder>,
}

struct Folder {
    modified: Option<String>,
}

impl Folder {
    fn read(path: &Path) -> Option<Self> {
        let modified = ndms_history::project_modified_date(path);
        (modified.is_some() || path.is_dir()).then_some(Self { modified })
    }
}

impl RecentProject {
    fn unchecked(path: PathBuf) -> Self {
        Self {
            title: files::title(&path),
            path,
            folder: None,
        }
    }

    fn read(path: PathBuf) -> Self {
        Self {
            folder: Folder::read(&path),
            ..Self::unchecked(path)
        }
    }

    pub(super) fn modified(&self) -> &str {
        self.folder
            .as_ref()
            .and_then(|folder| folder.modified.as_deref())
            .unwrap_or_default()
    }
}

/// A project that the start window opens after a frame has shown its row as opening. Opening
/// blocks the window, so the row could not say so later.
struct Opening {
    path: PathBuf,
    drawn: bool,
}

/// The saved recent list, newest first. Projects whose folder is missing stay in it unseen, so
/// they return with their folder.
#[derive(Default)]
pub(crate) struct RecentProjects {
    projects: Vec<RecentProject>,
    selected: Option<PathBuf>,
    opening: Option<Opening>,
    check: Option<Receiver<Vec<RecentProject>>>,
    due: bool,
}

impl RecentProjects {
    /// Reads every folder, so call it off the UI thread for a saved list.
    pub(crate) fn read(paths: Vec<PathBuf>) -> Self {
        Self {
            projects: paths.into_iter().map(RecentProject::read).collect(),
            ..Self::default()
        }
    }

    /// Lists nothing until the first check finds the folders.
    pub(crate) fn unchecked(paths: Vec<PathBuf>) -> Self {
        Self {
            projects: paths.into_iter().map(RecentProject::unchecked).collect(),
            due: true,
            ..Self::default()
        }
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.projects.iter().map(|project| project.path.as_path())
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.paths().any(|known| known == path)
    }

    pub(super) fn available(&self) -> impl Iterator<Item = &RecentProject> {
        self.projects
            .iter()
            .filter(|project| project.folder.is_some())
    }

    /// The chosen project, or the newest one until the user chooses. A choice whose folder went
    /// missing selects nothing instead of a neighbor.
    pub(super) fn is_selected(&self, project: &RecentProject) -> bool {
        match &self.selected {
            Some(path) => *path == project.path,
            None => self
                .available()
                .next()
                .is_some_and(|newest| newest.path == project.path),
        }
    }

    pub(super) fn select(&mut self, path: PathBuf) {
        self.selected = Some(path);
    }

    pub(super) fn begin_opening(&mut self, path: PathBuf) {
        self.opening = Some(Opening { path, drawn: false });
    }

    /// Call once for each frame of the start window. Returns the project to open now.
    pub(super) fn poll_opening(&mut self, ctx: &Context) -> Option<PathBuf> {
        let opening = self.opening.as_mut()?;
        if !std::mem::replace(&mut opening.drawn, true) {
            ctx.request_repaint();
            return None;
        }
        self.opening.take().map(|opening| opening.path)
    }

    pub(crate) fn opening(&self) -> Option<&Path> {
        self.opening.as_ref().map(|opening| opening.path.as_path())
    }

    pub(crate) fn cancel_opening(&mut self) {
        self.opening = None;
    }

    pub(crate) fn record(&mut self, path: PathBuf) {
        self.projects.retain(|project| project.path != path);
        self.projects.insert(0, RecentProject::read(path));
        self.projects.truncate(MAX_RECENT_PROJECTS);
        self.selected = None;
        self.check = None;
        self.due = true;
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        self.projects.retain(|project| project.path != path);
        self.selected = None;
    }

    /// Checks the folders again the next time the list is on screen.
    pub(crate) fn refresh(&mut self) {
        self.due = true;
    }

    /// Call while the list is on screen. Folders are read on a worker, and until it answers the
    /// list shows what the last check found.
    pub(crate) fn poll(&mut self, ctx: &Context) {
        self.due |= ctx.input(|input| input.events.contains(&Event::WindowFocused(true)));
        if let Some(check) = &self.check {
            match check.try_recv() {
                Ok(checked) => self.apply(checked),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.check = None;
        }
        if !std::mem::take(&mut self.due) || self.projects.is_empty() {
            return;
        }
        let paths: Vec<_> = self.paths().map(Path::to_path_buf).collect();
        let (send, check) = mpsc::channel();
        let context = ctx.clone();
        let started = std::thread::Builder::new()
            .name("ndms-recent-projects".into())
            .spawn(move || {
                let _ = send.send(paths.into_iter().map(RecentProject::read).collect());
                drop(send);
                context.request_repaint_of(ViewportId::ROOT);
            });
        self.check = started.is_ok().then_some(check);
    }

    fn apply(&mut self, checked: Vec<RecentProject>) {
        for found in checked {
            if let Some(project) = self
                .projects
                .iter_mut()
                .find(|project| project.path == found.path)
            {
                *project = found;
            }
        }
    }
}

#[cfg(test)]
mod tests;
