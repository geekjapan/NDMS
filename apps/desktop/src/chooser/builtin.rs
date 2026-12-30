// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use eframe::egui::{self, Key, Modifiers};

use super::{Mode, Options as FileDialog};
use crate::files::valid_folder_name;

// shortcut: large folders show a partial list, add paged listing if exact-path input is insufficient.
const ENTRY_LIMIT: usize = 8192;

struct Entry {
    path: PathBuf,
    name: String,
    directory: bool,
}

#[derive(Default)]
enum Prompt {
    #[default]
    Browse,
    CreateFolder(String),
    Replace(PathBuf),
}

pub(super) struct Chooser {
    dialog: FileDialog,
    mode: Mode,
    directory: PathBuf,
    location: String,
    filename: String,
    selected_filename: Option<OsString>,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    directory_limit_reached: bool,
    filter: usize,
    selected: BTreeSet<PathBuf>,
    prompt: Prompt,
    error: Option<String>,
    focus_row: Option<usize>,
    reset_scroll: bool,
}

impl Chooser {
    pub(super) fn new(dialog: FileDialog, mode: Mode) -> Self {
        let mut chooser = Self {
            filename: dialog.file_name.clone(),
            dialog,
            mode,
            selected_filename: None,
            directory: PathBuf::from("/"),
            location: String::from("/"),
            entries: Vec::new(),
            visible: Vec::new(),
            directory_limit_reached: false,
            filter: 0,
            selected: BTreeSet::new(),
            prompt: Prompt::Browse,
            error: None,
            focus_row: None,
            reset_scroll: false,
        };
        if let Some(directory) = chooser.dialog.directory.clone()
            && chooser.navigate(directory)
        {
            return chooser;
        }
        let initial = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok());
        if !initial.is_some_and(|path| chooser.navigate(path)) {
            chooser.navigate(PathBuf::from("/"));
        }
        chooser
    }

    fn navigate(&mut self, directory: PathBuf) -> bool {
        let open = || {
            let path = if directory
                .components()
                .any(|part| part == Component::ParentDir)
            {
                directory.canonicalize()?
            } else {
                std::path::absolute(&directory)?
            };
            let (entries, limit_reached) = read_directory(&path)?;
            Ok::<_, io::Error>((path, entries, limit_reached))
        };
        match open() {
            Ok((directory, entries, directory_limit_reached)) => {
                self.location = directory.to_string_lossy().into_owned();
                self.directory = directory;
                self.entries = entries;
                self.directory_limit_reached = directory_limit_reached;
                self.update_visible();
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(format!(
                    "Cannot read folder {}: {error}",
                    display_name(directory.as_os_str())
                ));
                false
            }
        }
    }

    fn update_visible(&mut self) {
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.directory || (self.mode != Mode::Folder && self.matches_filter(&entry.path))
            })
            .map(|(index, _)| index)
            .collect();
        self.selected.clear();
        self.focus_row = None;
        self.reset_scroll = true;
    }

    fn filter_extensions(&self) -> &[String] {
        self.dialog
            .filters
            .get(self.filter)
            .map_or(&[], |(_, extensions)| extensions)
    }

    fn matches_filter(&self, path: &Path) -> bool {
        let extensions = self.filter_extensions();
        extensions.is_empty()
            || extensions
                .iter()
                .any(|ext| ext == "*" || has_extension(path, ext))
    }

    fn selectable(&self, path: &Path, directory: bool) -> bool {
        if self.mode == Mode::Folder {
            return directory;
        }
        self.matches_filter(path)
            && (!directory
                || has_extension(path, "nota")
                || (self.mode != Mode::Save && has_extension(path, "vst3")))
    }

    fn select(&mut self, path: PathBuf) {
        self.error = None;
        if self.dialog.many(self.mode) {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
        } else {
            if self.mode == Mode::Save {
                let name = path.file_name().unwrap_or_default();
                self.filename = display_name(name);
                self.selected_filename = Some(name.to_os_string());
            }
            self.selected.clear();
            self.selected.insert(path);
        }
    }

    fn submit_location(&mut self) -> Option<Vec<PathBuf>> {
        if self.location == self.directory.to_string_lossy() {
            self.navigate(self.directory.clone());
            return None;
        }
        let path = self.directory.join(&self.location);
        match fs::metadata(&path) {
            Ok(metadata)
                if matches!(self.mode, Mode::Open | Mode::Many)
                    && (metadata.is_file() || metadata.is_dir())
                    && self.selectable(&path, metadata.is_dir()) =>
            {
                return Some(vec![path]);
            }
            Ok(metadata) if metadata.is_dir() => {
                self.navigate(path);
            }
            _ => {
                let message = match self.mode {
                    Mode::Folder | Mode::Save => "Enter an existing folder.",
                    Mode::Open | Mode::Many => "Enter an existing folder or a matching file.",
                };
                self.error = Some(message.into());
            }
        }
        None
    }

    fn submit(&mut self) -> Option<Vec<PathBuf>> {
        match self.mode {
            Mode::Save => self.submit_save(),
            Mode::Folder | Mode::Open | Mode::Many => {
                let paths = if self.mode == Mode::Folder && self.selected.is_empty() {
                    vec![self.directory.clone()]
                } else {
                    self.selected.iter().cloned().collect::<Vec<_>>()
                };
                if !paths.is_empty()
                    && paths.iter().all(|path| {
                        fs::metadata(path).is_ok_and(|meta| {
                            (meta.is_dir() || meta.is_file())
                                && self.selectable(path, meta.is_dir())
                        })
                    })
                {
                    return Some(paths);
                }
                self.error = Some(String::from("Choose an available item."));
                None
            }
        }
    }

    fn submit_save(&mut self) -> Option<Vec<PathBuf>> {
        let mut path = if let Some(name) = &self.selected_filename {
            self.directory.join(name)
        } else {
            if !valid_name(&self.filename) {
                self.error = Some(String::from("Enter a file name without a folder path."));
                return None;
            }
            self.directory.join(&self.filename)
        };
        let extensions = self.filter_extensions();
        if !self.matches_filter(&path)
            && let Some(extension) = extensions.iter().find(|extension| valid_name(extension))
        {
            let mut filename = path.file_name().unwrap_or_default().to_os_string();
            filename.push(".");
            filename.push(extension);
            path.set_file_name(filename);
        }
        self.accept_save(path, false)
    }

    fn accept_save(&mut self, path: PathBuf, confirmed: bool) -> Option<Vec<PathBuf>> {
        if !self.directory.is_dir() {
            self.error = Some(String::from(
                "The destination folder is no longer available.",
            ));
            return None;
        }
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(vec![path]),
            Ok(_) if has_extension(&path, "nota") => {
                self.error = Some(
                    "A Nota project destination must be unused. Choose a different name.".into(),
                );
            }
            Ok(metadata) if metadata.is_file() => {
                if confirmed {
                    return Some(vec![path]);
                }
                self.error = None;
                self.prompt = Prompt::Replace(path);
            }
            Ok(_) => {
                self.error = Some(String::from(
                    "Choose a different name. Only regular files can be replaced.",
                ))
            }
            Err(error) => self.error = Some(format!("Cannot check the destination: {error}")),
        }
        None
    }

    fn create_folder(&mut self, name: &str) -> bool {
        if !valid_name(name) {
            self.error = Some(String::from("Enter a folder name without a folder path."));
            return false;
        }
        let path = self.directory.join(name);
        if let Err(error) = fs::create_dir(&path) {
            self.error = Some(format!("Cannot create folder: {error}"));
            return false;
        }
        self.navigate(path);
        true
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> Option<Vec<PathBuf>> {
        if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            return Some(Vec::new());
        }

        egui::CentralPanel::default()
            .show(ctx, |ui| {
                if !self.dialog.title.is_empty() {
                    ui.heading(&self.dialog.title);
                }
                if let Some(error) = &self.error {
                    ui.label(error);
                }
                if !matches!(self.prompt, Prompt::Browse) {
                    return self.show_prompt(ui);
                }
                self.show_browser(ui)
            })
            .inner
    }

    fn show_prompt(&mut self, ui: &mut egui::Ui) -> Option<Vec<PathBuf>> {
        match &mut self.prompt {
            Prompt::Browse => None,
            Prompt::CreateFolder(name) => {
                let label = ui.label(loc("Folder name"));
                let field = ui
                    .add(
                        egui::TextEdit::singleline(name)
                            .id(ui.make_persistent_id("new_folder_name")),
                    )
                    .labelled_by(label.id);
                let enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                if ui.button(loc("Create")).clicked() || enter {
                    let name = name.clone();
                    if self.create_folder(&name) {
                        self.prompt = Prompt::Browse;
                    }
                }
                if ui.button(loc("Back")).clicked() {
                    self.prompt = Prompt::Browse;
                    self.error = None;
                }
                None
            }
            Prompt::Replace(path) => {
                ui.label(format!(
                    "Replace the existing file at {}?",
                    display_name(path.as_os_str())
                ));
                if ui.button(loc("Keep existing")).clicked() {
                    self.prompt = Prompt::Browse;
                    self.error = None;
                } else if ui.button(loc("Replace")).clicked() {
                    let path = path.clone();
                    self.prompt = Prompt::Browse;
                    return self.accept_save(path, true);
                }
                None
            }
        }
    }

    fn show_browser(&mut self, ui: &mut egui::Ui) -> Option<Vec<PathBuf>> {
        let mut submit_location = false;
        let new_folder_name = ui.make_persistent_id("new_folder_name");
        ui.horizontal_wrapped(|ui| {
            let parent = self.directory.parent();
            if ui
                .add_enabled(parent.is_some(), egui::Button::new(loc("Parent folder")))
                .clicked()
                && let Some(parent) = parent
            {
                self.navigate(parent.to_path_buf());
            }
            if ui.button(loc("Refresh")).clicked() {
                self.navigate(self.directory.clone());
            }
            if self.dialog.create_directories && ui.button(loc("New folder")).clicked() {
                self.error = None;
                self.prompt = Prompt::CreateFolder(String::new());
                ui.memory_mut(|memory| memory.request_focus(new_folder_name));
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label(loc("Location"));
            let width = (ui.available_width() - 44.0).max(40.0);
            let field = ui
                .add(egui::TextEdit::singleline(&mut self.location).desired_width(width))
                .labelled_by(label.id);
            submit_location = ui.button(loc("Go")).clicked()
                || (field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)));
        });
        if submit_location {
            return self.submit_location();
        }

        let has_filters = self.mode != Mode::Folder && !self.dialog.filters.is_empty();
        if has_filters {
            let mut filter = self.filter;
            let all_files = self.dialog.filters.len();
            ui.horizontal(|ui| {
                let label = ui.label(loc("File type"));
                egui::ComboBox::from_id_salt("file_type")
                    .selected_text(
                        self.dialog
                            .filters
                            .get(filter)
                            .map_or("All files", |(name, _)| name),
                    )
                    .show_ui(ui, |ui| {
                        for (index, (name, _)) in self.dialog.filters.iter().enumerate() {
                            ui.selectable_value(&mut filter, index, name);
                        }
                        if self.mode != Mode::Save {
                            ui.selectable_value(&mut filter, all_files, loc("All files"));
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
            if filter != self.filter {
                self.filter = filter;
                self.update_visible();
            }
        }
        if self.directory_limit_reached {
            ui.label(loc(
                "Showing part of this folder. Enter an exact path to find other items.",
            ));
        }

        let row_height = ui.spacing().interact_size.y;
        let reserved = if self.mode == Mode::Save { 2.0 } else { 1.0 };
        let list_height = (ui.available_height()
            - reserved * (row_height + ui.spacing().item_spacing.y))
            .max(row_height);
        let mut scroll = egui::ScrollArea::vertical()
            .max_height(list_height)
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }

        let mut row_action = None;
        let focus_row = self.focus_row.take();
        scroll.show_rows(ui, row_height, self.visible.len(), |ui, rows| {
            for row in rows {
                let entry = &self.entries[self.visible[row]];
                let selectable = self.selectable(&entry.path, entry.directory);
                let text = if entry.directory && (!selectable || self.mode == Mode::Folder) {
                    format!("{}/", entry.name)
                } else {
                    entry.name.clone()
                };
                let response = ui.add_sized(
                    [ui.available_width(), row_height],
                    egui::Button::selectable(self.selected.contains(&entry.path), text).truncate(),
                );
                if focus_row == Some(row) || response.clicked_by(egui::PointerButton::Primary) {
                    response.request_focus();
                }
                if response.has_focus() {
                    let (up, down) = ui.input_mut(|input| {
                        (
                            input.consume_key(Modifiers::NONE, Key::ArrowUp),
                            input.consume_key(Modifiers::NONE, Key::ArrowDown),
                        )
                    });
                    if up || down {
                        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    }
                    let next = if up {
                        row.checked_sub(1)
                    } else if down && row + 1 < self.visible.len() {
                        Some(row + 1)
                    } else {
                        None
                    };
                    if let Some(next) = next {
                        let step = row_height + ui.spacing().item_spacing.y;
                        let offset = if up { -step } else { step };
                        ui.scroll_to_rect_animation(
                            response.rect.translate(egui::vec2(0.0, offset)),
                            None,
                            egui::style::ScrollAnimation::none(),
                        );
                        self.focus_row = Some(next);
                        ui.ctx().request_repaint();
                    }
                }
                if response.clicked() || response.double_clicked() {
                    let activate = response.double_clicked()
                        || (response.has_focus()
                            && ui.input(|input| input.key_pressed(Key::Enter)));
                    row_action = Some((entry.path.clone(), entry.directory, selectable, activate));
                }
            }
        });
        if let Some((path, directory, selectable, activate)) = row_action {
            if directory && activate && (self.mode == Mode::Folder || !selectable) {
                self.navigate(path);
                return None;
            }
            if selectable {
                if self.mode != Mode::Many || !activate || !self.selected.contains(&path) {
                    self.select(path);
                }
                if activate && self.mode != Mode::Folder {
                    return self.submit();
                }
            }
        }

        if self.mode == Mode::Save {
            let mut enter = false;
            ui.horizontal(|ui| {
                let label = ui.label(loc("File name"));
                let field = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.filename).desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id);
                if field.changed() {
                    self.selected.clear();
                    self.selected_filename = None;
                    self.error = None;
                }
                enter = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            });
            if enter {
                return self.submit();
            }
        }

        let label = match self.mode {
            Mode::Open | Mode::Many => "Open",
            Mode::Folder => "Choose folder",
            Mode::Save => "Save",
        };
        ui.horizontal(|ui| {
            if ui.button(loc("Cancel")).clicked() {
                Some(Vec::new())
            } else if ui.button(label).clicked() {
                self.submit()
            } else {
                None
            }
        })
        .inner
    }
}

fn display_name(name: &OsStr) -> String {
    let mut display = String::new();
    for chunk in name.as_encoded_bytes().utf8_chunks() {
        for character in chunk.valid().chars() {
            if character == '\\' {
                display.push('\\');
            }
            display.push(character);
        }
        for byte in chunk.invalid() {
            write!(display, r"\x{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    display
}

fn valid_name(name: &str) -> bool {
    valid_folder_name(name) && !name.contains('\0')
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(extension))
}

fn read_directory(directory: &Path) -> io::Result<(Vec<Entry>, bool)> {
    let mut entries = Vec::new();
    let mut listing = fs::read_dir(directory)?;
    for entry in listing.by_ref().take(ENTRY_LIMIT).flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let directory = if kind.is_symlink() {
            let Ok(target) = fs::metadata(&path) else {
                continue;
            };
            if !target.is_dir() && !target.is_file() {
                continue;
            }
            target.is_dir()
        } else if kind.is_dir() || kind.is_file() {
            kind.is_dir()
        } else {
            continue;
        };
        entries.push(Entry {
            path,
            name: display_name(&entry.file_name()),
            directory,
        });
    }
    entries.sort_unstable_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok((entries, listing.next().is_some()))
}

#[cfg(test)]
mod tests;
