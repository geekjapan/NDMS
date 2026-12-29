// SPDX-License-Identifier: AGPL-3.0-only
// Sample folder behavior adapted from Nota, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui::{self, Context, Ui};

use super::{BrowserState, Preferences, Request, Tab, navigation, normalize, theme, user_dirs};
use crate::workspace_ui::project_focus;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Folders {
    rename: Option<Rename>,
    /// The default folder, while the browser asks whether to remove it.
    removing: Option<PathBuf>,
    legacy_overlap: bool,
    pub(super) unavailable: BTreeSet<PathBuf>,
}

struct Rename {
    root: PathBuf,
    draft: String,
    focus: bool,
}

pub(super) enum Action {
    Add(Vec<PathBuf>),
    Rename(PathBuf),
    SetDefault(PathBuf),
    Reveal(PathBuf),
    Remove(PathBuf),
}

fn conflict(path: &Path, registered: &Path) -> Option<&'static str> {
    if path == registered {
        Some("This sample folder is already registered")
    } else if path.starts_with(registered) {
        Some("This folder is inside a registered sample folder")
    } else if registered.starts_with(path) {
        Some("This folder contains a registered sample folder")
    } else {
        None
    }
}

pub(super) fn label<'a>(preferences: &'a Preferences, path: &'a Path) -> &'a str {
    preferences
        .folder_labels
        .get(path)
        .map(String::as_str)
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| navigation::name(path))
}

pub(super) fn matches(preferences: &Preferences, path: &Path, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let label = normalize(label(preferences, path));
    let original = normalize(navigation::name(path));
    query
        .split_whitespace()
        .all(|term| label.contains(term) || original.contains(term))
}

impl BrowserState {
    pub(super) fn approve_folder(&mut self, ctx: &Context, root: &Path) -> Result<(), String> {
        let root =
            fs::canonicalize(root).map_err(|error| format!("Could not open folder: {error}"))?;
        if !root.is_dir() || root.to_str().is_none() {
            return Err("Choose an audio directory with a Unicode path.".into());
        }
        for registered in &self.preferences.roots {
            if let Some(reason) = conflict(&root, registered).or_else(|| {
                let canonical = registered.canonicalize().ok()?;
                conflict(&root, &canonical)
            }) {
                return Err(format!("{reason} ({}).", registered.display()));
            }
        }
        if self.preferences.roots.is_empty() {
            self.preferences.default_folder = Some(root.clone());
        }
        self.preferences.roots.push(root.clone());
        self.dirty = true;
        self.rebuild_files();
        self.scan_folder(ctx, root);
        Ok(())
    }

    pub(super) fn open_picked_folder(
        &mut self,
        ctx: &Context,
        folder: &Path,
    ) -> Result<(), String> {
        if self.tab != Tab::Files || self.files.mode != navigation::Mode::Browse {
            return self.approve_folder(ctx, folder);
        }
        let location = folder
            .canonicalize()
            .map_err(|e| format!("Could not open folder: {e}"))?;
        if !self.in_approved_folder(&location) {
            self.approve_folder(ctx, &location)?;
        } else if !self.files.indexed_folder(&location) {
            return Err("This folder is not indexed yet. Refresh and try again.".into());
        }
        self.query.clear();
        self.index.clear_filters();
        self.browse_to(Some(location));
        self.files.focus_list = true;
        Ok(())
    }

    pub(super) fn check_existing_folders(&mut self) {
        // Resolve aliases for diagnostics only. Rewriting an old path could grant a new location.
        let paths: Vec<_> = self
            .preferences
            .roots
            .iter()
            .map(|path| (path, path.canonicalize().unwrap_or_else(|_| path.clone())))
            .collect();
        self.folders.legacy_overlap = paths.iter().enumerate().any(|(index, (path, canonical))| {
            paths[..index].iter().any(|(other, other_canonical)| {
                conflict(path, other).is_some() || conflict(canonical, other_canonical).is_some()
            })
        });
    }

    pub(crate) fn sample_pack_folder(&self) -> Option<&PathBuf> {
        self.preferences
            .default_folder
            .as_ref()
            .filter(|path| self.preferences.roots.contains(path))
            .or_else(|| self.preferences.roots.first())
    }

    pub(crate) fn refresh_sample_packs(&mut self, ctx: &Context, packs: BTreeSet<PathBuf>) {
        let refreshing = self.requests.iter().any(|r| matches!(r, Request::Refresh));
        let mut roots = BTreeSet::new();
        for pack in packs {
            let Some(root) = pack.parent().and_then(Path::parent) else {
                continue;
            };
            if !self.preferences.roots.iter().any(|path| path == root) {
                continue;
            }
            self.index.prioritize([pack.clone()]);
            if refreshing {
                continue;
            }
            if let Some(path) = &self.selected
                && path.starts_with(&pack)
            {
                if super::sample_index::signature(path).is_some() {
                    self.reload_sample(false);
                } else {
                    self.select_sample(None);
                }
            }
            roots.insert(root.to_owned());
        }
        for root in roots {
            self.scan_folder(ctx, root);
        }
    }

    pub(super) fn samples_location(&self) -> Option<&Path> {
        self.sample_pack_folder()
            .or_else(|| self.library_locations().samples.as_ref())
            .map(PathBuf::as_path)
    }

    /// Without a choice the library lives in the system's Music and Documents folders. A
    /// failure stays quiet here: "Use default folder" then offers it again and explains.
    pub(crate) fn adopt_default_folders(&mut self, ctx: &Context) {
        if self.settings_error.is_some() || self.state_root.is_none() {
            return;
        }
        if let Some(folder) = self.library_locations().samples.clone() {
            if self.preferences.roots.is_empty() {
                let _ = self.use_default_samples_folder(ctx);
            } else if self.sample_pack_folder() == Some(&folder) {
                let _ = user_dirs::create_default_folder(&folder);
            }
        }
        if self.preferences.projects_folder.is_none() {
            let _ = self.use_default_projects_folder();
        }
    }

    pub(super) fn use_default_samples_folder(&mut self, ctx: &Context) -> Result<(), String> {
        let Some(folder) = self.library_locations().samples.clone() else {
            return Ok(());
        };
        user_dirs::create_default_folder(&folder)?;
        self.approve_folder(ctx, &folder)
    }

    pub(super) fn default_folder(&self) -> Option<&PathBuf> {
        self.sample_pack_folder()
            .or_else(|| self.pack_roots.first())
    }

    pub(super) fn folder_action(&mut self, ctx: &Context, action: Action) -> Result<(), String> {
        match action {
            Action::Add(paths) => {
                let mut errors = Vec::new();
                for path in paths {
                    if let Err(error) = self.approve_folder(ctx, &path) {
                        errors.push(error);
                    }
                }
                if !errors.is_empty() {
                    // Report after the pump saves any folders accepted from the same drop.
                    self.notice = Some(Err(errors.join("\n")));
                }
            }
            Action::Rename(root) if self.preferences.roots.contains(&root) => {
                let draft = label(&self.preferences, &root).to_owned();
                self.folders.rename = Some(Rename {
                    root,
                    draft,
                    focus: true,
                });
                self.select_tab(Tab::Settings);
            }
            Action::SetDefault(root) if self.preferences.roots.contains(&root) => {
                if !root.is_dir() || !root.canonicalize().is_ok_and(|path| path == root) {
                    return Err("This sample folder is unavailable or its location changed.".into());
                }
                self.preferences.default_folder = Some(root);
                self.rebuild_navigation();
                self.dirty = true;
            }
            Action::Reveal(root)
                if self.in_approved_folder(&root) && self.files.indexed_folder(&root)
                    || self.files.listed_folder(&root) =>
            {
                let mut child = reveal_command(&root)?
                    .spawn()
                    .map_err(|error| format!("Could not show the sample folder: {error}"))?;
                std::thread::spawn(move || child.wait());
            }
            // Like Nota, the browser keeps at least one sample folder.
            Action::Remove(root) if self.preferences.roots.len() > 1 => {
                if let Some(index) = self.preferences.roots.iter().position(|path| path == &root) {
                    let was_default = self.sample_pack_folder() == Some(&root);
                    self.preferences.roots.remove(index);
                    if !self.preferences.roots.contains(&root) {
                        self.preferences.folder_labels.remove(&root);
                        if self
                            .preferences
                            .browse_folder
                            .as_ref()
                            .is_some_and(|p| p.starts_with(&root))
                        {
                            self.preferences.browse_folder = None;
                        }
                        if was_default {
                            let remaining = &self.preferences.roots;
                            self.preferences.default_folder =
                                remaining.get(index).or_else(|| remaining.last()).cloned();
                        }
                        self.folders.unavailable.remove(&root);
                        self.prune_folders();
                    }
                    self.check_existing_folders();
                    self.dirty = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Performs a choice from a folder's menu. Removing the default folder asks first.
    pub(super) fn choose_folder_action(&mut self, action: Action) {
        match action {
            // Dropping one of two equal registrations leaves the default in place.
            Action::Remove(root)
                if self.preferences.roots.len() > 1
                    && self.sample_pack_folder() == Some(&root)
                    && self
                        .preferences
                        .roots
                        .iter()
                        .filter(|path| **path == root)
                        .count()
                        == 1 =>
            {
                self.folders.removing = Some(root);
            }
            action => self.requests.push(Request::Folder(action)),
        }
    }

    pub(super) fn show_folder_removal(&mut self, ctx: &Context) {
        let Some(root) = self.folders.removing.take() else {
            return;
        };
        let roots = &self.preferences.roots;
        let Some(next) = roots
            .iter()
            .position(|path| path == &root)
            .and_then(|index| {
                roots
                    .get(index + 1)
                    .or_else(|| roots.get(index.checked_sub(1)?))
            })
        else {
            return;
        };
        let next = label(&self.preferences, next);
        let modal = egui::Modal::new("remove-default-folder".into()).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Remove the default sample folder?");
            ui.label(format!(
                "{next} becomes the default folder. Files stay on disk."
            ));
            ui.horizontal_wrapped(|ui| {
                let cancel = ui.button("Cancel");
                let confirm = ui.button("Remove from browser");
                (
                    project_focus(ui, cancel).clicked(),
                    project_focus(ui, confirm).clicked(),
                )
            })
            .inner
        });
        let (cancel, confirm) = modal.inner;
        if confirm {
            self.requests.push(Request::Folder(Action::Remove(root)));
        } else if !cancel && !modal.should_close() {
            self.folders.removing = Some(root);
        }
    }

    pub(super) fn show_folder_settings(&mut self, ui: &mut Ui) {
        ui.label(theme::strong("Sample folders", 15.0));
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::quiet_button("Add folder…")).clicked() {
                self.requests.push(Request::ChooseFolder);
            }
            if self.preferences.roots.is_empty()
                && let Some(path) = self.samples_location()
                && ui
                    .add(theme::quiet_button("Use default folder"))
                    .on_hover_text(format!("Add {} and create it if needed.", path.display()))
                    .clicked()
            {
                self.requests.push(Request::UseDefaultSamplesFolder);
            }
            if ui
                .add_enabled(self.roots().next().is_some(), theme::quiet_button("Rescan"))
                .clicked()
            {
                self.requests.push(Request::Refresh);
            }
        });
        if self.preferences.roots.is_empty()
            && let Some(path) = self.samples_location()
        {
            let text = format!("Default · {}", path.display());
            ui.add(egui::Label::new(theme::secondary(&text)).truncate())
                .on_hover_text(text);
        }
        if self.folders.legacy_overlap {
            ui.label(theme::secondary("Existing sample folders overlap. To resolve the overlap, remove a redundant registration. Files stay on disk."));
        }
        if let Some(mut rename) = self.folders.rename.take() {
            let title = ui.label("Folder display name");
            let edit = theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut rename.draft)
                    .hint_text("Use the folder name")
                    .id_salt("sample-folder-label"),
            )
            .labelled_by(title.id);
            if std::mem::take(&mut rename.focus) {
                edit.request_focus();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), edit.id) {
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(rename.draft.chars().count()),
                        )));
                    state.store(ui.ctx(), edit.id);
                }
            }
            let mut cancel = false;
            let mut save =
                edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                save |= ui.small_button("Save name").clicked();
                cancel = ui.small_button("Cancel").clicked();
            });
            if save {
                if self.preferences.roots.contains(&rename.root) {
                    let name = rename.draft.trim();
                    if name.is_empty() {
                        self.preferences.folder_labels.remove(&rename.root);
                    } else {
                        self.preferences
                            .folder_labels
                            .insert(rename.root, name.to_owned());
                    }
                    self.dirty = true;
                }
            } else if !cancel {
                self.folders.rename = Some(rename);
            }
        }
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .id_salt("sample-browser-folders")
            .max_height(180.0)
            .show(ui, |ui| {
                for (index, root) in self.preferences.roots.iter().enumerate() {
                    let default = self.default_folder() == Some(root);
                    let row = ui.push_id(index, |ui| {
                        let caption = label(&self.preferences, root);
                        let mut title = egui::RichText::new(caption);
                        if self.folders.unavailable.contains(root) {
                            title = theme::secondary(format!("{caption} (Unavailable)"));
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.add(egui::Label::new(title).truncate())
                                .on_hover_text(root.display().to_string());
                            if default {
                                ui.label(theme::secondary("Default · New packs in Downloaded"));
                            }
                        });
                        self.folder_buttons(ui, root)
                    });
                    chosen = chosen.take().or(row.inner);
                }
                for root in &self.pack_roots {
                    ui.label(theme::secondary(format!(
                        "Installed pack · {}",
                        root.file_name().unwrap_or_default().to_string_lossy()
                    )));
                }
            });
        if let Some(action) = chosen {
            self.choose_folder_action(action);
        }
    }

    pub(super) fn folder_buttons(&self, ui: &mut Ui, root: &Path) -> Option<Action> {
        let available = !self.folders.unavailable.contains(root);
        let can_set = available && self.sample_pack_folder().map(PathBuf::as_path) != Some(root);
        ui.horizontal_wrapped(|ui| {
            let rename = ui.small_button("Rename").clicked();
            let make_default = ui
                .add_enabled(can_set, egui::Button::new("Set as default").small())
                .on_hover_text("Use for Home and save new packs in Downloaded.")
                .clicked();
            let reveal = ui
                .add_enabled(
                    available,
                    egui::Button::new(format!("Show in {}", crate::file_reveal::manager_name()))
                        .small(),
                )
                .clicked();
            let remove = ui
                .add_enabled(
                    self.preferences.roots.len() > 1,
                    egui::Button::new("Remove from browser").small(),
                )
                .on_hover_text("Files stay on disk.")
                .clicked();
            if rename {
                Some(Action::Rename(root.to_owned()))
            } else if make_default {
                Some(Action::SetDefault(root.to_owned()))
            } else if reveal {
                Some(Action::Reveal(root.to_owned()))
            } else if remove {
                Some(Action::Remove(root.to_owned()))
            } else {
                None
            }
        })
        .inner
    }
}

fn reveal_command(path: &Path) -> Result<Command, String> {
    if !path.is_dir() || !path.canonicalize().is_ok_and(|canonical| canonical == path) {
        return Err("The registered sample folder is unavailable or its location changed.".into());
    }
    #[cfg(target_os = "macos")]
    return Ok({
        let mut open = Command::new("/usr/bin/open");
        open.arg("-R").arg(path);
        open
    });
    #[cfg(target_os = "linux")]
    return Ok({
        let mut open = Command::new("xdg-open");
        open.arg(path);
        open
    });
    #[cfg(windows)]
    return Ok({
        let path = path.to_str().ok_or("The folder path must be Unicode.")?;
        let path = if let Some(network) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{network}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
        };
        let windows = std::env::var_os("SystemRoot").ok_or("Windows directory unavailable.")?;
        let mut open = Command::new(PathBuf::from(windows).join("explorer.exe"));
        open.arg(path);
        open
    });
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    Err("Showing the folder in a file manager is unavailable on this OS.".into())
}
