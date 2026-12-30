// SPDX-License-Identifier: AGPL-3.0-only
// Sample folder behavior adapted from Nota, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui::{self, Context, Ui};

use super::{
    BrowserState, Preferences, Request, Tab, Translation, navigation, normalize, theme, user_dirs,
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Folders {
    rename: Option<Rename>,
    /// The default folder, while the user is asked whether to remove it.
    removing: Option<PathBuf>,
    legacy_overlap: bool,
    /// Settings shows the folders. It then takes the name field, the question and the drops.
    pub(super) in_settings: bool,
    /// Why Settings could not do the last thing asked of it.
    refusal: Option<String>,
    pub(super) unavailable: BTreeSet<PathBuf>,
}

struct Rename {
    root: PathBuf,
    draft: String,
    focus: bool,
}

pub(super) enum Action {
    Add(Vec<PathBuf>),
    /// Adds a folder of the browse view and says so.
    AddShown(PathBuf),
    Rename(PathBuf),
    SetDefault(PathBuf),
    Reveal(PathBuf),
    Remove(PathBuf),
    /// Removes the default folder after the user agreed.
    RemoveDefault(PathBuf),
}

/// The refusals of Nota's SampleFolderUi.cs:18-31. {0} is the name of the registered folder.
fn conflict(path: &Path, registered: &Path) -> Option<&'static str> {
    if path == registered {
        Some("This sample folder is already registered.")
    } else if path.starts_with(registered) {
        Some("This folder is inside the sample folder {0}.")
    } else if registered.starts_with(path) {
        Some("This folder contains the sample folder {0}.")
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
    pub(crate) fn approve_folder(&mut self, ctx: &Context, root: &Path) -> Result<(), String> {
        let tr = &Translation::shared(ctx);
        let root = fs::canonicalize(root)
            .map_err(|error| tr.format("Could not open folder: {0}", &[&error.to_string()]))?;
        if !root.is_dir() || root.to_str().is_none() {
            return Err("Choose an audio directory with a Unicode path.".into());
        }
        for registered in &self.preferences.roots {
            if let Some(reason) = conflict(&root, registered).or_else(|| {
                let canonical = registered.canonicalize().ok()?;
                conflict(&root, &canonical)
            }) {
                return Err(tr.format(reason, &[label(&self.preferences, registered)]));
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

    /// One folder opens in the browse view. Several are only added, as the ones that Settings
    /// asks for are.
    fn add_picked_folders(&mut self, ctx: &Context, folders: Vec<PathBuf>) -> Result<(), String> {
        match folders.as_slice() {
            [folder] if !self.folders.in_settings => self.open_picked_folder(ctx, folder),
            _ => self.folder_action(ctx, Action::Add(folders)),
        }
    }

    pub(super) fn folder_request(&mut self, ctx: &Context, request: Request) -> Result<(), String> {
        let tr = &Translation::shared(ctx);
        match request {
            Request::ChooseFolder => {
                let mut dialog = crate::chooser::FileDialog::new()
                    .set_title(tr.text("Choose a sample folder to add and index"));
                if let Some(folder) = self.sample_picker_directory() {
                    dialog = dialog.set_directory(folder);
                }
                dialog
                    .pick_folders()
                    .map_or(Ok(()), |folders| self.add_picked_folders(ctx, folders))
            }
            Request::ChooseProjectsFolder => {
                let mut dialog = crate::chooser::FileDialog::new()
                    .set_title(tr.text("Choose a projects folder"));
                if let Some(folder) = self.project_picker_directory() {
                    dialog = dialog.set_directory(folder);
                }
                dialog
                    .pick_folder()
                    .map_or(Ok(()), |folder| self.set_projects_folder(&folder))
            }
            Request::UseDefaultSamplesFolder => self.use_default_samples_folder(ctx),
            Request::UseDefaultProjectsFolder => self.use_default_projects_folder(),
            Request::Folder(action) => self.folder_action(ctx, action),
            _ => Ok(()),
        }
    }

    /// Settings opened or left the page that holds the folders.
    pub(crate) fn set_folders_in_settings(&mut self, shown: bool) {
        if self.folders.in_settings != shown {
            self.folders.in_settings = shown;
            self.folders.rename = None;
            self.folders.removing = None;
            self.folders.refusal = None;
        }
    }

    /// The sample folders and the projects folder in Settings (PreferencesWindow.cs 880-890).
    /// It works without a project, and each change is saved at once.
    pub(crate) fn show_library_folders(&mut self, ui: &mut Ui) {
        let tr = &Translation::shared(ui.ctx());
        let list = ui
            .scope(|ui| self.show_folder_settings(ui, true))
            .response
            .rect;
        if let Some(refusal) = &self.folders.refusal {
            ui.colored_label(theme::color(theme::DANGER), refusal);
        }
        ui.label(theme::secondary(tr.text(
            "The browser's Files tab shows every folder here. Downloaded sample packs go into the default folder. Removing a folder only takes it out of the browser — nothing on disk changes.",
        )));
        ui.separator();
        ui.label(theme::strong(tr.text("Content folders"), 15.0));
        ui.horizontal_wrapped(|ui| {
            ui.label(tr.text("Projects"));
            let choose = theme::quiet_button(tr.text("Choose…"));
            if ui.add(choose).clicked() {
                self.requests.push(Request::ChooseProjectsFolder);
            }
            let custom = self.preferences.projects_folder.is_some();
            ui.label(theme::secondary(tr.text(if custom {
                "custom"
            } else {
                "default"
            })));
        });
        if let Some(path) = self.projects_location() {
            let path = path.display().to_string();
            ui.add(egui::Label::new(theme::secondary(&path)).truncate())
                .on_hover_text(path);
        }

        let dropped: Vec<_> = ui.input(|input| {
            let over = input
                .pointer
                .hover_pos()
                .is_some_and(|at| list.contains(at));
            let files = input.raw.dropped_files.iter().filter(|_| over);
            files
                .filter_map(|file| file.path.clone())
                .filter(|path| path.is_dir())
                .collect()
        });
        if !dropped.is_empty() {
            self.requests.push(Request::Folder(Action::Add(dropped)));
        }
        self.confirm_removal(ui.ctx());
        let (requests, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition(|request| {
                matches!(
                    request,
                    Request::ChooseFolder
                        | Request::ChooseProjectsFolder
                        | Request::UseDefaultSamplesFolder
                        | Request::Folder(_)
                )
            });
        self.requests = others;
        if requests.is_empty() && !self.dirty {
            return;
        }
        self.notice = None;
        self.folders.refusal = None;
        for request in requests {
            if let Err(error) = self.folder_request(ui.ctx(), request) {
                self.notice = Some(Err(error));
            }
        }
        // A failure to save is the one to show.
        let _ = self.save_changes();
        if let Some(Err(error)) = &self.notice {
            self.folders.refusal = Some(error.clone());
        }
        ui.ctx().request_repaint();
    }

    pub(super) fn open_picked_folder(
        &mut self,
        ctx: &Context,
        folder: &Path,
    ) -> Result<(), String> {
        if self.tab != Tab::Files || self.files.mode != navigation::Mode::Browse {
            return self.approve_folder(ctx, folder);
        }
        let location = folder.canonicalize().map_err(|error| {
            Translation::shared(ctx).format("Could not open folder: {0}", &[&error.to_string()])
        })?;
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
        if !packs.is_empty() {
            self.devices.packs.rescan();
        }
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
            Action::AddShown(path) => {
                self.approve_folder(ctx, &path)?;
                self.notice = Some(Ok(
                    Translation::shared(ctx).format("Added {0}", &[navigation::name(&path)])
                ));
            }
            Action::Rename(root) if self.preferences.roots.contains(&root) => {
                let draft = label(&self.preferences, &root).to_owned();
                self.folders.rename = Some(Rename {
                    root,
                    draft,
                    focus: true,
                });
                if !self.folders.in_settings {
                    self.select_tab(Tab::Settings);
                }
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
            Action::Remove(root)
                if self.preferences.roots.len() > 1 && self.sample_pack_folder() == Some(&root) =>
            {
                self.folders.removing = Some(root);
            }
            Action::Remove(root) | Action::RemoveDefault(root)
                if self.preferences.roots.len() > 1 =>
            {
                if let Some(index) = self.preferences.roots.iter().position(|path| path == &root) {
                    let was_default = self.sample_pack_folder() == Some(&root);
                    let next_default = self.next_default(index).cloned();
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
                            self.preferences.default_folder = next_default;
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

    /// The default folder once the folder at `index` is gone.
    fn next_default(&self, index: usize) -> Option<&PathBuf> {
        let roots = &self.preferences.roots;
        roots
            .get(index + 1)
            .or_else(|| roots.get(index.checked_sub(1)?))
    }

    /// Asks before the default folder is removed, as Nota's SampleFolderUi.cs:50-66 does.
    pub(super) fn confirm_removal(&mut self, ctx: &Context) {
        let Some(root) = &self.folders.removing else {
            return;
        };
        let index = self.preferences.roots.iter().position(|path| path == root);
        let Some(next) = index.and_then(|index| self.next_default(index)) else {
            self.folders.removing = None;
            return;
        };
        let tr = &Translation::shared(ctx);
        let modal = egui::Modal::new("remove-default-sample-folder".into()).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(tr.text("Remove the default sample folder?"));
            ui.label(tr.format(
                "{0} becomes the default sample folder. Files stay on disk.",
                &[label(&self.preferences, next)],
            ));
            ui.horizontal(|ui| {
                (
                    ui.button(tr.text("Cancel")).clicked(),
                    ui.button(tr.text("Remove from browser")).clicked(),
                )
            })
            .inner
        });
        let (cancel, remove) = modal.inner;
        if cancel || remove || modal.should_close() {
            let root = self.folders.removing.take();
            self.requests.extend(
                root.filter(|_| remove)
                    .map(|root| Request::Folder(Action::RemoveDefault(root))),
            );
        }
    }

    pub(super) fn show_folder_settings(&mut self, ui: &mut Ui, in_settings: bool) {
        let tr = &Translation::shared(ui.ctx());
        ui.label(theme::strong(tr.text("Sample folders"), 15.0));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(theme::quiet_button(tr.text("Add folder…")))
                .clicked()
            {
                self.requests.push(Request::ChooseFolder);
            }
            if self.preferences.roots.is_empty()
                && let Some(path) = self.samples_location()
                && ui
                    .add(theme::quiet_button(tr.text("Use default folder")))
                    .on_hover_text(tr.format(
                        "Add {0} and create it if needed.",
                        &[&path.display().to_string()],
                    ))
                    .clicked()
            {
                self.requests.push(Request::UseDefaultSamplesFolder);
            }
            if !in_settings
                && ui
                    .add_enabled(
                        self.roots().next().is_some(),
                        theme::quiet_button(tr.text("Rescan")),
                    )
                    .clicked()
            {
                self.requests.push(Request::Refresh);
            }
        });
        if self.preferences.roots.is_empty()
            && let Some(path) = self.samples_location()
        {
            let text = tr.format("Default · {0}", &[&path.display().to_string()]);
            ui.add(egui::Label::new(theme::secondary(&text)).truncate())
                .on_hover_text(text);
        }
        if self.folders.legacy_overlap {
            ui.label(theme::secondary(tr.text("Existing sample folders overlap. To resolve the overlap, remove a redundant registration. Files stay on disk.")));
        }
        if in_settings == self.folders.in_settings
            && let Some(mut rename) = self.folders.rename.take()
        {
            let title = ui.label(tr.text("Folder display name"));
            let edit = theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut rename.draft)
                    .hint_text(tr.text("Use the folder name"))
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
                save |= ui.small_button(tr.text("Save name")).clicked();
                cancel = ui.small_button(tr.text("Cancel")).clicked();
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
                            title = theme::secondary(tr.format("{0} (Unavailable)", &[caption]));
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.add(egui::Label::new(title).truncate())
                                .on_hover_text(root.display().to_string());
                            if default {
                                ui.label(theme::secondary(
                                    tr.text("Default · New packs in Downloaded"),
                                ));
                            }
                        });
                        self.folder_buttons(ui, root)
                    });
                    if let Some(action) = row.inner {
                        self.requests.push(Request::Folder(action));
                    }
                }
                for root in &self.pack_roots {
                    let name = root.file_name().unwrap_or_default().to_string_lossy();
                    ui.label(theme::secondary(
                        tr.format("Installed pack · {0}", &[&name]),
                    ));
                }
            });
    }

    pub(super) fn folder_buttons(&self, ui: &mut Ui, root: &Path) -> Option<Action> {
        let tr = &Translation::shared(ui.ctx());
        let available = !self.folders.unavailable.contains(root);
        let can_set = available && self.sample_pack_folder().map(PathBuf::as_path) != Some(root);
        ui.horizontal_wrapped(|ui| {
            let rename = ui.small_button(tr.text("Rename")).clicked();
            let make_default = ui
                .add_enabled(
                    can_set,
                    egui::Button::new(tr.text("Set as default")).small(),
                )
                .on_hover_text(tr.text("Use for Home and save new packs in Downloaded."))
                .clicked();
            let reveal = ui
                .add_enabled(
                    available,
                    egui::Button::new(super::results::show_in(tr)).small(),
                )
                .clicked();
            let remove = ui
                .add_enabled(
                    self.preferences.roots.len() > 1,
                    egui::Button::new(tr.text("Remove from browser")).small(),
                )
                .on_hover_text(tr.text("Files stay on disk."))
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
