// SPDX-License-Identifier: AGPL-3.0-only
// One root for settings, logs and recovery follows Nota's NotaPaths.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Ui};

use super::translations::Translation;
use crate::theme;

/// Moves everything NDMS keeps for itself, like Nota's NOTA_DATA_DIR.
const OVERRIDE: &str = "NDMS_DESKTOP_STATE_DIR";
pub(crate) const LOGS: &str = "logs";
pub(crate) const RECOVERY: &str = "recovery";
pub(crate) const RECORDINGS: &str = "recordings";

pub(crate) fn override_root() -> Option<PathBuf> {
    std::env::var_os(OVERRIDE)
        .filter(|root| !root.is_empty())
        .map(|root| std::path::absolute(&root).unwrap_or_else(|_| root.into()))
}

pub(super) fn show(
    ui: &mut Ui,
    translation: &Translation,
    root: Option<&Path>,
    error: &mut Option<String>,
) {
    let tr = |text: &'static str| translation.text(text);
    ui.strong(tr("Where NDMS keeps its files"));
    let Some(root) = root else {
        ui.small(tr(
            "No folder is available, so nothing is kept between launches.",
        ));
        return;
    };
    let show = tr("Show in {manager}").replace("{manager}", crate::file_reveal::manager_name());
    for (label, folder) in [
        ("Settings", root.to_path_buf()),
        ("Logs", root.join(LOGS)),
        ("Autosaves and crash recovery", root.join(RECOVERY)),
        ("Unfinished recordings", root.join(RECORDINGS)),
    ] {
        ui.horizontal_wrapped(|ui| {
            let title = ui.label(tr(label));
            let button = egui::Button::new(&show).small();
            if ui
                .add_enabled(folder.is_dir(), button)
                .labelled_by(title.id)
                .clicked()
            {
                *error = crate::file_reveal::reveal_folder(&folder).err();
            }
        });
        let path = theme::secondary(folder.display().to_string());
        ui.add(egui::Label::new(path).wrap());
    }
    if let Some(error) = error {
        ui.colored_label(theme::color(theme::DANGER), &*error);
    }
    let hint = tr("To keep all of these elsewhere, start NDMS with {variable} set to that folder.");
    ui.small(hint.replace("{variable}", OVERRIDE));
}

#[cfg(test)]
mod tests;
