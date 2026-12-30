// SPDX-License-Identifier: AGPL-3.0-only

//! Saves that stopped between their steps, found when a project opens or NDMS starts.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Label, RichText};
use ndms_history::{HistoryError, RecoveryStore, RestoredSave, RestoredState, RunningSave};

use crate::{
    files,
    playback::Playback,
    settings::Translation,
    theme::{DANGER, primary_button, quiet_button, secondary, strong},
};

/// A save of `project` that did not finish, and what became of it.
pub(crate) struct Found {
    pub(crate) project: PathBuf,
    pub(crate) outcome: Result<RestoredSave, HistoryError>,
}

/// Finishes or takes back a stopped save of the project at `path`.
pub(super) fn restore(path: &Path) -> Option<Found> {
    let outcome = ndms_history::restore_interrupted_save(path).transpose()?;
    Some(Found {
        project: path.to_owned(),
        outcome,
    })
}

/// Does so for every project that a running save named in the state folder.
pub(super) fn restore_named(state_root: &Path) -> Vec<Found> {
    store(state_root)
        .unfinished_saves()
        .into_iter()
        .map(|(project, outcome)| Found { project, outcome })
        .collect()
}

pub(crate) fn store(state_root: &Path) -> RecoveryStore {
    RecoveryStore::new(&state_root.join(crate::settings::storage::RECOVERY))
}

/// Call before the folder of `project` is replaced, and keep the result until it is.
pub(crate) fn begin_replacing(
    saves: &Option<RecoveryStore>,
    playback: &mut Playback,
    project: &Path,
) -> Option<RunningSave> {
    // Windows does not rename a folder while a file in it is open.
    if cfg!(windows) {
        playback.close_streamed_files();
    }
    saves.as_ref()?.begin_save(project).ok()
}

pub(crate) enum Reply {
    Close,
    Reveal(PathBuf),
}

/// Shows where the folders of these saves are.
pub(crate) fn show(ctx: &egui::Context, tr: &Translation, saves: &[Found]) -> Option<Reply> {
    let text = |key: &'static str| tr.text(key);
    let result = egui::Modal::new("unfinished-saves".into()).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.label(strong(text("A save did not finish"), 21.0));
        let mut reveal = None;
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (index, found) in saves.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.add_space(6.0);
                        ui.label(strong(files::title(&found.project), 14.0));
                        if let Some(place) = found.explain(ui, tr) {
                            reveal = Some(Reply::Reveal(place.to_owned()));
                        }
                    });
                }
            });
        ui.add_space(9.0);
        if ui.add(primary_button(text("Close"))).clicked() {
            Some(Reply::Close)
        } else {
            reveal
        }
    });
    match result.inner {
        None if result.should_close() => Some(Reply::Close),
        reply => reply,
    }
}

impl Found {
    /// Returns the folder that the user wants to see.
    fn explain(&self, ui: &mut egui::Ui, tr: &Translation) -> Option<&Path> {
        let (message, places): (_, &[PathBuf]) = match &self.outcome {
            Ok(RestoredSave { state, other, .. }) => (
                match (state, other) {
                    (RestoredState::New, Some(_)) => {
                        "The save is now finished. The project as it was before that save is here:"
                    }
                    (RestoredState::New, None) => "The save is now finished.",
                    (RestoredState::Previous, Some(_)) => {
                        "The project is as it was before that save. What was being saved is here:"
                    }
                    (RestoredState::Previous, None) => "The project is as it was before that save.",
                },
                other.as_slice(),
            ),
            Err(HistoryError::Interrupted { places, .. }) => (
                "NDMS could not tell which folder is right, so it changed nothing. Look at these:",
                places,
            ),
            Err(HistoryError::Busy(_)) => (
                "Another program is saving this project. Open it again after that.",
                &[],
            ),
            Err(error) => {
                ui.label(RichText::new(error.to_string()).color(DANGER));
                return None;
            }
        };
        ui.label(tr.text(message));
        for place in places {
            ui.add(Label::new(secondary(place.display().to_string())).wrap());
        }
        let folder = places.iter().find(|place| place.is_dir())?;
        let show = tr.format("Show in {0}", &[crate::file_reveal::manager_name()]);
        ui.add(quiet_button(show))
            .clicked()
            .then_some(folder.as_path())
    }
}
