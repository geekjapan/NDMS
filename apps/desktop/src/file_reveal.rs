// SPDX-License-Identifier: AGPL-3.0-only
// Locate behavior adapted from Nota, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui::{Button, Ui};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::theme::menu::{self, Glyph};

pub(crate) enum ClipLocation {
    Browser(String),
    FileManager(String),
}

pub(crate) fn manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Finder"
    } else if cfg!(windows) {
        "Explorer"
    } else {
        "file manager"
    }
}

pub(crate) fn source<'a>(
    document: &ProjectDocument,
    clip: &'a Value,
    locate: impl FnOnce(&str) -> Option<PathBuf>,
) -> Option<(&'a str, PathBuf)> {
    let original = clip["source"].as_str();
    let reference = original.or_else(|| clip["sample"].as_str())?;
    let path = document
        .resolve_sample(reference)
        .ok()
        .or_else(|| original.and_then(locate))?;
    let root = document.root();
    // Legacy external references have no source field. Private staged audio is not provenance.
    let legacy = (root.as_os_str().is_empty() || !path.starts_with(root))
        && document.asset_roots().any(|root| path.starts_with(root));
    (original.is_some() || legacy).then_some((reference, path))
}

pub(crate) fn clip_menu(
    ui: &mut Ui,
    document: &ProjectDocument,
    clip: &Value,
    location: &mut Option<ClipLocation>,
) {
    menu::submenu(ui, Glyph::Search, "Locate", |ui| {
        let original = source(document, clip, |reference| {
            crate::browser::OriginPaths::menu_source(ui.ctx(), reference)
        })
        .map(|(reference, _)| reference);
        let reveal = original.or_else(|| {
            let root = document.root();
            let reference = clip["sample"].as_str()?;
            (!root.as_os_str().is_empty()
                && document
                    .resolve_sample(reference)
                    .is_ok_and(|path| path.starts_with(root)))
            .then_some(reference)
        });
        if ui
            .add_enabled(original.is_some(), Button::new(loc("In browser")))
            .clicked()
            && let Some(reference) = original
        {
            *location = Some(ClipLocation::Browser(reference.to_owned()));
            ui.close();
        }
        if ui
            .add_enabled(
                reveal.is_some(),
                Button::new(format!("In {}", manager_name())),
            )
            .clicked()
            && let Some(reference) = reveal
        {
            *location = Some(ClipLocation::FileManager(reference.to_owned()));
            ui.close();
        }
    });
}

pub(crate) fn reveal(path: &Path) -> Result<(), String> {
    launch(command(path)?)
}

pub(crate) fn reveal_folder(path: &Path) -> Result<(), String> {
    launch(command_for(path, true)?)
}

pub(crate) fn reveal_project(path: &Path) -> Result<(), String> {
    let command = command_for_location(path, true, true)?;
    launch(command)
}

fn launch(mut command: Command) -> Result<(), String> {
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not show the location: {error}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn command(path: &Path) -> Result<Command, String> {
    command_for(path, false)
}

fn command_for(path: &Path, folder: bool) -> Result<Command, String> {
    command_for_location(path, folder, !folder)
}

fn command_for_location(path: &Path, folder: bool, select: bool) -> Result<Command, String> {
    let kind = if folder { "folder" } else { "file" };
    if !path.is_absolute()
        || !path.canonicalize().is_ok_and(|resolved| resolved == path)
        || if folder {
            !path.is_dir()
        } else {
            !path.is_file()
        }
    {
        return Err(format!(
            "The {kind} is unavailable or its location changed."
        ));
    }
    #[cfg(target_os = "macos")]
    return Ok({
        let mut open = Command::new("/usr/bin/open");
        if select {
            open.arg("-R");
        }
        open.arg(path);
        open
    });
    #[cfg(target_os = "linux")]
    return Ok({
        let mut open = Command::new("xdg-open");
        open.arg(if select {
            path.parent().ok_or("The location has no parent.")?
        } else {
            path
        });
        open
    });
    #[cfg(windows)]
    return Ok({
        use std::os::windows::process::CommandExt;

        let path = path.to_str().ok_or("The file path must be Unicode.")?;
        let path = if let Some(network) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{network}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
        };
        if path.contains('"') {
            return Err("Explorer cannot reveal a file path containing a quote.".into());
        }
        // Explorer parses its comma-separated options itself.
        let windows = std::env::var_os("SystemRoot").ok_or("Windows directory unavailable.")?;
        let mut open = Command::new(std::path::PathBuf::from(windows).join("explorer.exe"));
        if select {
            open.raw_arg(format!(r#"/select,"{path}""#));
        } else {
            open.arg(path);
        }
        open
    });
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    Err(format!(
        "Showing the {kind} in a file manager is unavailable on this OS."
    ))
}

#[cfg(test)]
mod tests;
