// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's HistoryView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use eframe::egui::{
    self, Button, Context, Label, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use ndms_history::{HistoryIndex, Version, VersionAnnotation, VersionChanges};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, Stamp};

use crate::settings::Translation;
use crate::theme::menu::{self, Glyph};
use crate::theme::{AMBER, DANGER, SUBTLE, quiet_button, secondary, strong};
use crate::{Action, Desktop, Modal, Transition, files};

mod graph;
mod summary;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;

pub(crate) struct HistoryBrowser {
    index: HistoryIndex,
    graph: graph::Graph,
    selected: BTreeSet<usize>,
    anchor: Option<usize>,
    source: Option<(PathBuf, ndms_session::Stamp)>,
    remove: Option<Removal>,
    starred_only: bool,
    scroll_to: Option<usize>,
    draft: Option<Draft>,
    confirm_switch: bool,
    error: Option<String>,
    /// What each version that was on screen changed. None when it cannot be worked out.
    changes: HashMap<String, Option<VersionChanges>>,
    /// The newest project format that this build opens.
    max_format: u32,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    retained: Vec<ndms_history::RetainedCopy>,
}

struct Draft {
    label: String,
    note: String,
}

impl Draft {
    fn of(version: &Version) -> Self {
        Self {
            label: version.label.clone().unwrap_or_default(),
            note: version.note.clone().unwrap_or_default(),
        }
    }
}

/// What the menu of a row asked for.
enum Pick {
    Switch,
    Copy,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    CopyToFolder,
    Annotate,
    RemoveName,
    RemoveNote,
    Star,
    Remove(Vec<String>),
}

pub(crate) enum Removal {
    Selected(Vec<String>),
    All,
}

pub(crate) enum Choice {
    Copy(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    CopyToFolder(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Switch(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Reveal(PathBuf),
    Annotate(String, VersionAnnotation),
    Remove(Removal),
    Close,
}

#[derive(Default)]
pub(crate) struct DockControls {
    language: Translation,
    can_edit: bool,
    can_switch: bool,
    can_clear: bool,
}

#[derive(Default)]
pub(crate) struct Docked {
    source: Option<(PathBuf, Stamp)>,
    view: Option<Result<HistoryBrowser, String>>,
    pub(crate) choice: Option<Choice>,
}

impl Docked {
    pub(crate) fn invalidate(&mut self) {
        self.source = None;
        self.view = None;
        self.choice = None;
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, session: &ProjectSession, controls: DockControls) {
        let root = session.document().root();
        let stamp = session.stamp();
        let language = &controls.language;
        let refresh = !root.as_os_str().is_empty() && {
            let button = ui.add(quiet_button(language.text("Refresh")));
            super::project_focus(ui, button).clicked()
        };
        if refresh
            || self
                .source
                .as_ref()
                .is_none_or(|(path, drawn)| path != root || *drawn != stamp)
        {
            let same = !refresh && self.source.as_ref().is_some_and(|(path, _)| path == root);
            self.source = Some((root.to_owned(), stamp));
            // An edit of the song leaves the list and its selection alone.
            if same
                && let Some(Ok(view)) = &mut self.view
                && view.source.is_some()
                && ndms_history::read_history(root).is_ok_and(|index| index == view.index)
            {
                view.source = self.source.clone();
            } else {
                self.view = Some(if root.as_os_str().is_empty() {
                    Ok(HistoryBrowser::new(HistoryIndex::default()))
                } else {
                    ndms_history::read_history(root)
                        .map(|index| HistoryBrowser::new(index).for_project(root.to_owned(), stamp))
                        .map_err(|error| {
                            format!(
                                "{} — {error}",
                                language.text("Could not read version history")
                            )
                        })
                });
            }
        }
        self.choice = egui::ScrollArea::vertical()
            .id_salt("browser-history")
            .show(ui, |ui| match self.view.as_mut()? {
                Ok(view) => view.show_contents(ui, &controls, false),
                Err(error) => {
                    ui.label(secondary(error.as_str()).color(DANGER));
                    None
                }
            })
            .inner;
    }
}

impl HistoryBrowser {
    pub(crate) fn new(index: HistoryIndex) -> Self {
        Self {
            graph: graph::Graph::new(&index.versions),
            index,
            selected: BTreeSet::new(),
            anchor: None,
            source: None,
            remove: None,
            starred_only: false,
            scroll_to: None,
            draft: None,
            confirm_switch: false,
            error: None,
            changes: HashMap::new(),
            max_format: ProjectDocument::new().original_version(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            retained: Vec::new(),
        }
    }

    pub(crate) fn for_project(mut self, path: PathBuf, stamp: ndms_session::Stamp) -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.retained = ndms_history::retained_copies(&path).unwrap_or_default();
        }
        self.source = Some((path, stamp));
        self
    }

    /// Read what the versions about to be drawn changed, each of them once.
    fn describe(&mut self, versions: impl IntoIterator<Item = usize>) {
        let Some((root, _)) = &self.source else {
            return;
        };
        let missing: Vec<_> = versions
            .into_iter()
            .map(|version| self.index.versions[version].id.as_str())
            .filter(|id| !self.changes.contains_key(*id))
            .collect();
        if missing.is_empty() {
            return;
        }
        let mut found =
            self.index
                .summarize_versions(root, missing.iter().copied(), self.max_format);
        let read: Vec<_> = missing
            .into_iter()
            .map(|id| (id.to_owned(), found.remove(id)))
            .collect();
        self.changes.extend(read);
    }

    fn changes(&self, version: &Version, language: &Translation) -> Vec<String> {
        match self.changes.get(&version.id) {
            Some(Some(changes)) => summary::parts(changes, language),
            _ => Vec::new(),
        }
    }

    /// The name, else the first line of the note, else what changed, else the number.
    fn title(&self, version: usize, language: &Translation) -> String {
        let saved = &self.index.versions[version];
        saved
            .label
            .as_deref()
            .or_else(|| saved.note.as_deref().and_then(|note| note.lines().next()))
            .map(str::to_owned)
            .or_else(|| {
                let changes = self.changes(saved, language);
                (!changes.is_empty()).then(|| changes[..changes.len().min(2)].join(" · "))
            })
            .unwrap_or_else(|| format!("{} {}", language.text("Version"), version + 1))
    }

    fn can_open(&self, version: &Version) -> bool {
        version.project_format <= self.max_format
    }

    fn show(&mut self, ui: &mut Ui, controls: &DockControls) -> Option<Choice> {
        ui.set_width(460.0);
        self.show_contents(ui, controls, true)
    }

    fn show_contents(
        &mut self,
        ui: &mut Ui,
        controls: &DockControls,
        modal: bool,
    ) -> Option<Choice> {
        let language = &controls.language;
        let can_switch = controls.can_switch;
        let can_remove = controls.can_edit && self.source.is_some();
        let tr = |s: &'static str| language.text(s);
        ui.label(strong(tr("Version history"), 21.0));
        if let Some(Removal::All) = &self.remove {
            ui.label(tr("Version recording is off."));
            if let Some((path, _)) = &self.source {
                ui.label(path.display().to_string());
            }
            ui.label(format!(
                "{} · {}",
                tr("Versions to remove"),
                self.index.versions.len()
            ));
            ui.label(tr("Remove every version from this project, including starred versions and notes? The current song and audio will stay. A backup will keep the full history."));
            return ui
                .horizontal_wrapped(|ui| {
                    let keep = ui.add(quiet_button(tr("Keep versions")));
                    if modal && ui.memory(|memory| memory.top_modal_layer() != Some(ui.layer_id()))
                    {
                        keep.request_focus();
                    }
                    if keep.clicked() || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                        self.remove = None;
                        return modal.then_some(Choice::Close);
                    }
                    if ui
                        .add_enabled(
                            can_remove && controls.can_clear,
                            Button::new(RichText::new(tr("Remove all versions")).color(DANGER)),
                        )
                        .clicked()
                    {
                        return self.remove.take().map(Choice::Remove);
                    }
                    None
                })
                .inner;
        }
        if let Some(Removal::Selected(ids)) = &self.remove {
            let ids = ids.clone();
            let ids_set: HashSet<_> = ids.iter().collect();
            self.describe(
                (0..self.index.versions.len())
                    .filter(|&row| ids_set.contains(&self.index.versions[row].id))
                    .collect::<Vec<_>>(),
            );
            ui.label(tr("Remove these versions from the history? The current version and audio will be kept."));
            egui::ScrollArea::vertical()
                .max_height(185.0)
                .show(ui, |ui| {
                    for (row, version) in self.index.versions.iter().enumerate() {
                        if ids_set.contains(&version.id) {
                            ui.label(format!(
                                "{} · {}",
                                self.title(row, language),
                                version.created_at
                            ));
                        }
                    }
                });
            let (remove, cancel) = ui
                .horizontal_wrapped(|ui| {
                    (
                        ui.add_enabled(
                            can_remove,
                            Button::new(RichText::new(tr("Remove versions")).color(DANGER)),
                        )
                        .clicked(),
                        ui.add(quiet_button(tr("Cancel"))).clicked(),
                    )
                })
                .inner;
            if remove {
                return self.remove.take().map(Choice::Remove);
            }
            if cancel || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.remove = None;
            }
            return None;
        }
        if self.index.versions.is_empty() {
            ui.label(secondary(tr("No saved versions.")));
        } else {
            self.confirm_switch &= can_switch;
            let browsing = self.draft.is_none() && !self.confirm_switch;
            let mut chosen = None;
            ui.add_enabled_ui(browsing, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .checkbox(&mut self.starred_only, tr("Starred only"))
                        .changed()
                        && self.starred_only
                    {
                        self.selected.retain(|&row| {
                            self.index.versions[self.graph.rows[row].version].starred
                        });
                        self.anchor = self.anchor.filter(|row| self.selected.contains(row));
                    }
                    if can_remove {
                        ui.menu_button(tr("History options"), |ui| {
                            let ids = self.unnamed();
                            if ui
                                .add_enabled(
                                    !ids.is_empty(),
                                    Button::new(tr("Remove unnamed versions…")),
                                )
                                .clicked()
                            {
                                self.remove = Some(Removal::Selected(ids));
                                self.error = None;
                                ui.close();
                            }
                            if controls.can_clear && ui.button(tr("Remove all versions…")).clicked()
                            {
                                self.remove = Some(Removal::All);
                                self.error = None;
                                ui.close();
                            }
                        });
                    }
                });
                chosen = self.rows(ui, language, can_switch, can_remove, browsing);
                if can_remove && !self.selected.is_empty() {
                    let ids = self.deletable(self.selected.iter().copied());
                    if ids.len() < self.selected.len() {
                        ui.label(secondary(tr("The current version will be kept.")));
                    }
                    if ui
                        .add_enabled(
                            !ids.is_empty(),
                            quiet_button(tr("Remove selected versions…")),
                        )
                        .clicked()
                    {
                        self.remove = Some(Removal::Selected(ids));
                        self.error = None;
                    }
                }
            });
            if chosen.is_some() {
                return chosen;
            }
        }

        if self.remove.is_some() {
            return None;
        }
        if let Some(choice) = self.details(ui, language, can_switch) {
            return Some(choice);
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(DANGER));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(choice) = self.retained(ui, language) {
            return Some(choice);
        }
        (modal && ui.add(quiet_button(tr("Close"))).clicked()).then_some(Choice::Close)
    }

    /// The complete copies that saves left beside the project.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn retained(&self, ui: &mut Ui, language: &Translation) -> Option<Choice> {
        use ndms_history::RetainedKind;

        if self.retained.is_empty() {
            return None;
        }
        let tr = |s: &'static str| language.text(s);
        let heading = format!(
            "{} · {}",
            tr("Copies beside the project"),
            self.retained.len()
        );
        let now = chrono::Local::now();
        let mut chosen = None;
        egui::CollapsingHeader::new(heading)
            .id_salt("retained-copies")
            .show(ui, |ui| {
                ui.label(secondary(tr("Remove a replaced project or an earlier copy yourself when you no longer need it. NDMS never does.")));
                egui::ScrollArea::vertical()
                    .id_salt("retained-list")
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for copy in &self.retained {
                            let mut kind = Cow::from(tr(match copy.kind {
                                RetainedKind::Saved => "Before a save",
                                RetainedKind::Replaced => "Replaced project",
                                RetainedKind::Unrecorded => "Earlier copy or unfinished save",
                            }));
                            if let Some(time) = &copy.created_at {
                                kind.to_mut().push_str(" · ");
                                kind.to_mut().push_str(&summary::long_time(time, now));
                            }
                            ui.label(kind);
                            ui.add(Label::new(secondary(copy.path.display().to_string())).wrap());
                            let show = format!("Show in {}", crate::file_reveal::manager_name());
                            if ui.add(quiet_button(show)).clicked() {
                                chosen = Some(Choice::Reveal(copy.path.clone()));
                            }
                        }
                    });
            });
        chosen
    }

    fn rows(
        &mut self,
        ui: &mut Ui,
        language: &Translation,
        can_switch: bool,
        can_remove: bool,
        browsing: bool,
    ) -> Option<Choice> {
        const HEIGHT: f32 = 24.0;
        const TIME: f32 = 74.0;
        let tr = |s: &'static str| language.text(s);
        let shown: Vec<_> = if self.starred_only {
            self.graph
                .rows
                .iter()
                .enumerate()
                .filter_map(|(row, item)| self.index.versions[item.version].starred.then_some(row))
                .collect()
        } else {
            (0..self.graph.rows.len()).collect()
        };
        if shown.is_empty() {
            ui.label(secondary(tr("No starred versions.")));
            return None;
        }
        let now = chrono::Local::now();
        let lane_width = if self.starred_only {
            12.0
        } else {
            (ui.available_width().min(360.0) / 3.0 / self.graph.lanes as f32).min(12.0)
        };
        let graph_width = if self.starred_only {
            12.0
        } else {
            lane_width * self.graph.lanes as f32
        };
        let mut clicked = None;
        let mut pressed = None;
        let mut picked = None;
        let stride = HEIGHT + ui.spacing().item_spacing.y;
        let mut list = egui::ScrollArea::vertical()
            .id_salt(if self.starred_only { "starred" } else { "tree" })
            .max_height(300.0);
        if let Some(row) = self.scroll_to.take()
            && !self.starred_only
        {
            list = list.vertical_scroll_offset(row as f32 * stride);
        }
        list.show_rows(ui, HEIGHT, shown.len(), |ui, visible| {
            let drawn: Vec<_> = shown[visible.clone()]
                .iter()
                .map(|&row| self.graph.rows[row].version)
                .collect();
            self.describe(drawn);
            let origin = ui.cursor().min - vec2(0.0, visible.start as f32 * stride);
            let point = |row: usize, lane: usize| {
                origin
                    + vec2(
                        (lane as f32 + 0.5) * lane_width,
                        row as f32 * stride + HEIGHT / 2.0,
                    )
            };

            if !self.starred_only {
                for (row, item) in self.graph.rows[..visible.end].iter().enumerate() {
                    let Some(parent) = item.parent.filter(|&parent| parent >= visible.start) else {
                        continue;
                    };
                    let child = point(row, item.lane);
                    let parent = point(parent, self.graph.rows[parent].lane);
                    let stroke = Stroke::new(1.0, SUBTLE);
                    if child.x == parent.x {
                        ui.painter().line_segment([child, parent], stroke);
                    } else {
                        let elbow = pos2(child.x, parent.y - HEIGHT / 3.0);
                        ui.painter()
                            .add(egui::Shape::line(vec![child, elbow, parent], stroke));
                    }
                }
            }

            for display_row in visible {
                let row = shown[display_row];
                let item = &self.graph.rows[row];
                let version = &self.index.versions[item.version];
                let head = self.index.head.as_deref() == Some(version.id.as_str());
                let lane = if self.starred_only { 0 } else { item.lane };
                let dot = point(display_row, lane);
                ui.painter().circle_filled(
                    dot,
                    if head { 4.0 } else { 3.0 },
                    if head { AMBER } else { SUBTLE },
                );
                let mut caption = self.title(item.version, language);
                if version.starred {
                    caption.push_str(" ★");
                }
                if head {
                    caption.push_str("  ·  ");
                    caption.push_str(tr("Current version"));
                }
                ui.horizontal(|ui| {
                    ui.allocate_exact_size(vec2(graph_width, HEIGHT), Sense::hover());
                    let response = ui.add_sized(
                        [(ui.available_width() - TIME).max(TIME), HEIGHT],
                        Button::selectable(self.selected.contains(&row), caption).truncate(),
                    );
                    ui.label(secondary(summary::short_time(&version.created_at, now)));
                    let response = super::project_focus(ui, response);
                    if response.clicked() {
                        clicked = Some(display_row);
                        response.request_focus();
                    }
                    let entered = response.has_focus()
                        && self.selected.len() == 1
                        && self.selected.contains(&row)
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if browsing
                        && can_switch
                        && !head
                        && self.can_open(version)
                        && (entered || response.double_clicked())
                    {
                        picked = Some((row, Pick::Switch));
                    }
                    let response = response.on_hover_ui(|ui| {
                        let title = self.title(item.version, language);
                        let changes = self.changes(version, language).join(" · ");
                        for line in [
                            Some(title.as_str()),
                            Some(changes.as_str()),
                            version.note.as_deref(),
                        ]
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .filter(|&(index, line)| !line.is_empty() && (index == 0 || line != title))
                        {
                            ui.label(line.1);
                        }
                    });
                    if !browsing {
                        return;
                    }
                    if response.secondary_clicked() {
                        pressed = Some(row);
                    }
                    response.context_menu(|ui| {
                        let many = self.selected.len() > 1 && self.selected.contains(&row);
                        picked = if many {
                            self.selection_menu(ui, language, can_remove)
                        } else {
                            self.version_menu(ui, language, row, can_switch, can_remove)
                        }
                        .map(|pick| (row, pick));
                    });
                });
            }
        });
        if let Some(clicked) = clicked {
            let modifiers = ui.input(|input| input.modifiers);
            let row = shown[clicked];
            let anchor = self
                .anchor
                .and_then(|anchor| shown.iter().position(|&row| row == anchor));
            if let Some(anchor) = anchor.filter(|_| modifiers.shift) {
                if !modifiers.command {
                    self.selected.clear();
                }
                self.selected.extend(
                    shown[anchor.min(clicked)..=anchor.max(clicked)]
                        .iter()
                        .copied(),
                );
            } else if modifiers.command {
                if !self.selected.remove(&row) {
                    self.selected.insert(row);
                }
                self.anchor = Some(row);
            } else {
                self.select(Some(row));
            }
            self.error = None;
        }
        if let Some(row) = pressed.filter(|row| !self.selected.contains(row)) {
            self.select(Some(row));
        }
        let (row, pick) = picked?;
        let version = &self.index.versions[self.graph.rows[row].version];
        let annotate = |annotation| Some(Choice::Annotate(version.id.clone(), annotation));
        let mut annotation = VersionAnnotation::default();
        match pick {
            Pick::Copy => return Some(Choice::Copy(version.id.clone())),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Pick::CopyToFolder => return Some(Choice::CopyToFolder(version.id.clone())),
            Pick::Star => {
                annotation.starred = Some(!version.starred);
                return annotate(annotation);
            }
            Pick::RemoveName => {
                annotation.label = Some(String::new());
                return annotate(annotation);
            }
            Pick::RemoveNote => {
                annotation.note = Some(String::new());
                return annotate(annotation);
            }
            Pick::Annotate => {
                let draft = Draft::of(version);
                self.select(Some(row));
                self.draft = Some(draft);
            }
            Pick::Switch => {
                self.select(Some(row));
                self.confirm_switch = true;
            }
            Pick::Remove(ids) => {
                self.remove = Some(Removal::Selected(ids));
                self.error = None;
            }
        }
        None
    }

    /// Everything one version offers, for the row under the pointer.
    fn version_menu(
        &self,
        ui: &mut Ui,
        language: &Translation,
        row: usize,
        can_switch: bool,
        can_remove: bool,
    ) -> Option<Pick> {
        let item = &self.graph.rows[row];
        let version = &self.index.versions[item.version];
        let head = self.index.head.as_ref() == Some(&version.id);
        let tr = |label: &'static str| language.text(label);
        let kind = if head { "Current version" } else { "Version" };
        // HistoryView.cs:382-385.
        let saved = summary::long_time(&version.created_at, chrono::Local::now());
        menu::header(
            ui,
            version.label.as_deref().unwrap_or(&saved),
            None,
            tr(kind),
        );
        let can_open = self.can_open(version);

        let mut pick = None;
        let mut offer = |ui: &mut Ui, icon, label: &str, enabled, choice| {
            if menu::item(ui, icon, label, enabled, "") {
                pick = Some(choice);
            }
        };
        let switch = tr("Switch to this version…");
        let can_switch = can_switch && !head && can_open;
        offer(ui, Glyph::Arrow, switch, can_switch, Pick::Switch);
        offer(ui, Glyph::Duplicate, tr("Open copy…"), can_open, Pick::Copy);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        offer(
            ui,
            Glyph::Folder,
            copy_folder_label(language),
            can_open,
            Pick::CopyToFolder,
        );
        ui.separator();
        let editable = cfg!(any(target_os = "macos", target_os = "linux"));
        let edit = tr("Edit annotations…");
        offer(ui, Glyph::Edit, edit, editable, Pick::Annotate);
        if version.label.is_some() {
            let label = tr("Remove name");
            offer(ui, Glyph::Close, label, editable, Pick::RemoveName);
        }
        if version.note.is_some() {
            let label = tr("Remove note");
            offer(ui, Glyph::Close, label, editable, Pick::RemoveNote);
        }
        let star = if version.starred {
            "Unstar version"
        } else {
            "Star version"
        };
        offer(ui, Glyph::Star, tr(star), editable, Pick::Star);
        ui.separator();
        if menu::danger(ui, tr("Remove version…"), can_remove && !head) {
            pick = Some(Pick::Remove(vec![version.id.clone()]));
        }
        pick
    }

    fn selection_menu(
        &self,
        ui: &mut Ui,
        language: &Translation,
        can_remove: bool,
    ) -> Option<Pick> {
        let count = self.selected.len();
        let name = if language.uses_japanese() {
            format!("{count} 件の版")
        } else {
            format!("{count} versions")
        };
        menu::header(ui, &name, None, "");
        let ids = self.deletable(self.selected.iter().copied());
        let label = language.text("Remove selected versions…");
        menu::danger(ui, label, can_remove && !ids.is_empty()).then_some(Pick::Remove(ids))
    }

    fn details(&mut self, ui: &mut Ui, language: &Translation, can_switch: bool) -> Option<Choice> {
        if self.selected.len() > 1 {
            ui.label(format!(
                "{} {}",
                self.selected.len(),
                language.text("versions selected")
            ));
            return None;
        }
        let row = *self.selected.first()?;
        let described = [Some(row), self.graph.rows[row].parent]
            .into_iter()
            .flatten()
            .map(|row| self.graph.rows[row].version)
            .collect::<Vec<_>>();
        self.describe(described);
        let item = &self.graph.rows[row];
        let version = &self.index.versions[item.version];
        let tr = |s: &'static str| language.text(s);
        let title = self.title(item.version, language);
        let changes = self.changes(version, language).join(" · ");
        ui.separator();
        ui.add(Label::new(strong(&title, 15.0)).truncate());
        let mut saved = summary::long_time(&version.created_at, chrono::Local::now());
        if !version.app_version.is_empty() {
            // NDMS writes its own name here, Nota only its number.
            let nota = if version.app_version.starts_with("NDMS") {
                ""
            } else {
                "Nota "
            };
            saved.push_str(&format!(" · {nota}{}", version.app_version));
        }
        if version.added_bytes > 0 {
            saved.push_str(&format!(
                " · +{}",
                crate::browser::format_size(version.added_bytes)
            ));
        }
        ui.label(secondary(saved));
        if let Some(draft) = &mut self.draft {
            let name = ui.label(tr("Version name"));
            ui.add(TextEdit::singleline(&mut draft.label).desired_width(f32::INFINITY))
                .labelled_by(name.id);
            let note = ui.label(tr("Version note"));
            egui::ScrollArea::vertical()
                .id_salt("note-editor")
                .max_height(84.0)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut draft.note)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3),
                    )
                    .labelled_by(note.id);
                });
            let (apply, cancel) = ui
                .horizontal(|ui| {
                    (
                        ui.add(quiet_button(tr("Apply"))).clicked(),
                        ui.add(quiet_button(tr("Cancel"))).clicked(),
                    )
                })
                .inner;
            let choice = apply.then(|| {
                Choice::Annotate(
                    version.id.clone(),
                    VersionAnnotation {
                        label: Some(draft.label.clone()),
                        note: Some(draft.note.clone()),
                        starred: None,
                    },
                )
            });
            if cancel {
                self.draft = None;
                self.error = None;
            }
            return choice;
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.confirm_switch {
            ui.label(tr("Switch this project to the selected version? What the version history does not hold stays in a copy beside it."));
            return ui
                .horizontal_wrapped(|ui| {
                    if ui.add(quiet_button(tr("Cancel"))).clicked() {
                        self.confirm_switch = false;
                    }
                    ui.add(quiet_button(tr("Switch version")))
                        .clicked()
                        .then(|| Choice::Switch(version.id.clone()))
                })
                .inner;
        }
        if !changes.is_empty() && changes != title {
            egui::ScrollArea::vertical()
                .id_salt("saved-changes")
                .max_height(56.0)
                .show(ui, |ui| ui.label(secondary(&changes)));
        }
        if let Some(note) = version.note.as_ref().filter(|&note| *note != title) {
            egui::ScrollArea::vertical()
                .id_salt("saved-note")
                .max_height(56.0)
                .show(ui, |ui| ui.label(note));
        }
        let can_open = self.can_open(version);
        if !can_open {
            ui.label(secondary(tr("Saved by a newer Nota.")));
        }
        if let Some(parent) = item.parent.filter(|_| changes.is_empty()) {
            let before = &self.index.versions[self.graph.rows[parent].version];
            for change in version.changed_sidecars(before) {
                use ndms_history::VersionSidecar;
                let label = match change {
                    VersionSidecar::ControllerOverrides if language.uses_japanese() => {
                        "コントローラーの割当"
                    }
                    VersionSidecar::ControllerOverrides => tr("Controller assignments"),
                    VersionSidecar::MidiMap if language.uses_japanese() => "MIDI マップ",
                    VersionSidecar::MidiMap => tr("MIDI map"),
                    _ => continue,
                };
                ui.label(secondary(label));
            }
        }
        if let Some(parent) = item.parent
            && !self.starred_only
        {
            let title = self.title(self.graph.rows[parent].version, language);
            let caption = format!("{} · {title}", tr("Parent version"));
            if ui.add(quiet_button(caption).truncate()).clicked() {
                self.select(Some(parent));
                self.scroll_to = Some(parent);
                return None;
            }
        }
        ui.horizontal_wrapped(|ui| {
            // A key that does not fit goes to the next line whole.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            if ui
                .add_enabled(can_open, quiet_button(tr("Open copy…")))
                .clicked()
            {
                return Some(Choice::Copy(version.id.clone()));
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if ui
                .add_enabled(can_open, quiet_button(copy_folder_label(language)))
                .clicked()
            {
                return Some(Choice::CopyToFolder(version.id.clone()));
            }
            if can_switch
                && can_open
                && self.index.head.as_ref() != Some(&version.id)
                && ui
                    .add(quiet_button(tr("Switch to this version…")))
                    .clicked()
            {
                self.confirm_switch = true;
                self.error = None;
            }
            ui.add_enabled_ui(cfg!(any(target_os = "macos", target_os = "linux")), |ui| {
                if ui.add(quiet_button(tr("Edit annotations…"))).clicked() {
                    self.draft = Some(Draft::of(version));
                }
                let star = if version.starred {
                    "Unstar version"
                } else {
                    "Star version"
                };
                ui.add(quiet_button(tr(star))).clicked().then(|| {
                    Choice::Annotate(
                        version.id.clone(),
                        VersionAnnotation {
                            starred: Some(!version.starred),
                            ..VersionAnnotation::default()
                        },
                    )
                })
            })
            .inner
        })
        .inner
    }

    fn deletable(&self, rows: impl IntoIterator<Item = usize>) -> Vec<String> {
        rows.into_iter()
            .map(|row| &self.index.versions[self.graph.rows[row].version].id)
            .filter(|id| self.index.head.as_ref() != Some(id))
            .cloned()
            .collect()
    }

    fn unnamed(&self) -> Vec<String> {
        let parents: HashSet<_> = self
            .index
            .versions
            .iter()
            .filter_map(|version| version.parent.as_deref())
            .collect();
        self.index
            .versions
            .iter()
            .filter(|v| {
                self.index.head.as_ref() != Some(&v.id)
                    && v.label.is_none()
                    && v.note.is_none()
                    && !v.starred
                    && parents.contains(v.id.as_str())
            })
            .map(|version| version.id.clone())
            .collect()
    }

    fn select(&mut self, row: Option<usize>) {
        self.selected.clear();
        self.selected.extend(row);
        self.anchor = row;
        self.confirm_switch = false;
        self.draft = None;
        self.error = None;
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn copy_folder_label(language: &Translation) -> &str {
    if language.uses_japanese() {
        "空の .nota フォルダーにコピー…"
    } else {
        language.text("Copy to empty .nota folder…")
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn choose_copy_folder(language: &Translation, parent: Option<&std::path::Path>) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(path) = files::TEST_DESTINATION.with_borrow_mut(Option::take) {
        return Some(path);
    }
    let mut dialog = crate::chooser::FileDialog::new()
        .set_title(copy_folder_label(language))
        .set_can_create_directories(true);
    if let Some(parent) = parent {
        dialog = dialog.set_directory(parent);
    }
    dialog.pick_folder()
}

impl Desktop {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn adopt_switched_version(
        &mut self,
        document: ndms_project::ProjectDocument,
        backup: &std::path::Path,
        ctx: &egui::Context,
    ) {
        let mut copy = None;
        if let Some(workspace) = &mut self.workspace {
            self.midi_monitor
                .invalidate_device_locations(&workspace.session);
            copy = workspace.working_copy.take();
        }
        self.replace(document, ctx);
        self.restore_custom_approvals();
        // The session that read the previous tree is gone.
        let kept = match copy.map(|copy| copy.settle_previous(backup)) {
            Some(Ok(kept)) => kept,
            _ => Some(backup.to_owned()),
        };
        let language = self.settings.current.ui_language();
        self.status(match kept {
            Some(kept) => format!(
                "{} {}",
                language.text("Previous copy saved at"),
                kept.display()
            ),
            None => format!(
                "{} {}",
                language.text("Switched to"),
                self.current_version(language)
            ),
        });
        self.update_save_location(false);
    }

    /// The open version by name and time.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn current_version(&self, language: crate::settings::Language) -> String {
        let Some(index) = self
            .path()
            .and_then(|path| ndms_history::read_history(path).ok())
        else {
            return self.title();
        };
        let head = index.head.as_ref();
        let Some(version) = index.versions.iter().find(|v| Some(&v.id) == head) else {
            return self.title();
        };
        let time = summary::long_time(&version.created_at, chrono::Local::now());
        match &version.label {
            Some(label) => format!("{} “{label}” ({time})", language.text("the version")),
            None => format!("{} {time}", language.text("the version of")),
        }
    }

    /// Restore a version into the open project. Unsaved edits were saved or given up before.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn switch_version(&mut self, ctx: &Context, id: &str) {
        const FAILED: &str = "Could not switch versions";
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let Some(copy) = &mut workspace.working_copy else {
            self.error(FAILED, "Save the project first.");
            return;
        };
        let root = workspace.session.document().root();
        let switched = copy.make_private().and_then(|kept| {
            let index = ndms_history::read_history(root)?;
            let (document, backup) = copy.switch_version(&index, id)?;
            Ok((document, backup, kept))
        });
        match switched {
            Ok((document, backup, kept)) => {
                self.adopt_switched_version(document, &backup, ctx);
                if let Some(kept) = kept.filter(|kept| kept.exists())
                    && let Some(notice) = &mut self.notice
                {
                    notice
                        .message
                        .push_str(&format!(" · Previous copy in {}", kept.display()));
                }
            }
            Err(error) => self.error(FAILED, error),
        }
    }

    /// Whether versions of the open project can be removed now.
    fn history_editable(&self) -> bool {
        !self.recording.busy()
            && self.export.is_none()
            && self.after_export.is_none()
            && self.pending_project_save.is_none()
            && self.workspace.as_ref().is_some_and(|workspace| {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                return workspace.working_copy.is_some();
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                workspace.path().is_some()
            })
    }

    pub(super) fn history_dock_controls(&self) -> DockControls {
        let can_edit = self.history_editable();
        // Switching replaces the project folder in one step, which needs a working copy.
        let can_switch = can_edit && cfg!(any(target_os = "macos", target_os = "linux"));
        DockControls {
            language: self.settings.preview().translation(),
            can_edit,
            can_switch,
            can_clear: can_switch
                && !self.dirty()
                && !self.settings.current.record_version_history
                && self.freeze.is_none()
                && self.check_version_copy().is_ok(),
        }
    }

    pub(super) fn offer_history_cleanup(&mut self) {
        if self.modal.is_some() || !self.history_dock_controls().can_clear {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let Some(path) = workspace.path() else { return };
        match ndms_history::read_history(path) {
            Ok(index) if !index.versions.is_empty() => {
                let mut browser = HistoryBrowser::new(index)
                    .for_project(path.to_owned(), workspace.session.stamp());
                browser.remove = Some(Removal::All);
                self.modal = Some(Modal::Versions(Box::new(browser)));
            }
            Ok(_) => {}
            Err(error) => self.error("Could not read version history", error),
        }
    }

    fn history_source_current(&self, browser: &HistoryBrowser) -> bool {
        browser.source.as_ref().is_none_or(|(path, stamp)| {
            self.workspace.as_ref().is_some_and(|workspace| {
                workspace.path() == Some(path.as_path()) && workspace.session.stamp() == *stamp
            })
        })
    }

    pub(super) fn show_version_history(
        &mut self,
        ctx: &Context,
        actions: &mut Vec<Action>,
        mut browser: Box<HistoryBrowser>,
    ) {
        let controls = self.history_dock_controls();
        if !self.history_source_current(&browser) {
            self.status(
                controls
                    .language
                    .text("The project changed. Reopen version history."),
            );
            return;
        }
        // Pin the top, so that the rows stay under the pointer when a selection adds details.
        let id = egui::Id::new("version-history");
        let top = ctx.content_rect().height() * 0.06;
        let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, top));
        let result = egui::Modal::new(id)
            .area(area)
            .show(ctx, |ui| browser.show(ui, &controls));
        let keep = match result.inner {
            Some(choice) => self.apply_history_choice(ctx, actions, &mut browser, choice),
            None => !result.should_close(),
        };
        if keep {
            self.modal = Some(Modal::Versions(browser));
        }
    }

    pub(crate) fn apply_docked_history(&mut self, ctx: &Context, choice: Choice) {
        let Some(Ok(mut view)) = self.browser.history.view.take() else {
            return;
        };
        if !self.history_source_current(&view) || view.source.is_none() {
            self.browser.history.invalidate();
            return;
        }
        let mut actions = Vec::new();
        if self.apply_history_choice(ctx, &mut actions, &mut view, choice) {
            self.browser.history.view = Some(Ok(view));
        } else {
            self.browser.history.invalidate();
        }
        for action in actions {
            self.dispatch(action, ctx);
        }
    }

    fn apply_history_choice(
        &mut self,
        #[cfg_attr(
            not(any(target_os = "macos", target_os = "linux")),
            allow(unused_variables)
        )]
        ctx: &Context,
        actions: &mut Vec<Action>,
        browser: &mut HistoryBrowser,
        choice: Choice,
    ) -> bool {
        let language = self.settings.preview().ui_language();
        match choice {
            Choice::Copy(id) => {
                if let Some(destination) = files::choose_destination(
                    language.text("Save version as a new project"),
                    &format!("{} version", self.title()),
                    "nota",
                    self.parent(),
                ) {
                    actions.push(Action::Transition(Transition::Checkout { id, destination }));
                    return false;
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Choice::CopyToFolder(id) => {
                if let Some(destination) =
                    choose_copy_folder(&self.settings.preview().translation(), self.parent())
                {
                    actions.push(Action::Transition(Transition::Checkout { id, destination }));
                    return false;
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Choice::Switch(id) => {
                browser.confirm_switch = false;
                self.request_transition(Transition::SwitchVersion(id), ctx);
                return false;
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Choice::Reveal(path) => {
                if let Err(error) = crate::file_reveal::reveal_project(&path) {
                    browser.error = Some(error);
                }
            }
            Choice::Annotate(id, annotation) => {
                let Some(workspace) = &mut self.workspace else {
                    return false;
                };
                let path = workspace.session.document().root();
                if path.as_os_str().is_empty() {
                    return false;
                }
                let annotate =
                    || ndms_history::annotate_version(path, &browser.index, &id, &annotation);
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                let update = match &mut workspace.working_copy {
                    Some(copy) => copy.annotate(&browser.index, &id, &annotation),
                    None => annotate(),
                };
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                let update = annotate();
                match update {
                    Ok(index) => {
                        browser.index = index;
                        let selected = browser.selected.first().copied().filter(|&row| {
                            !browser.starred_only
                                || browser.index.versions[browser.graph.rows[row].version].starred
                        });
                        browser.select(selected);
                    }
                    Err(error) => {
                        browser.error = Some(format!(
                            "{} — {error}",
                            language.text("Could not update version annotations")
                        ))
                    }
                }
            }
            Choice::Remove(Removal::All) => {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if browser.source.is_some()
                    && self.history_dock_controls().can_clear
                    && let Some(copy) = self
                        .workspace
                        .as_mut()
                        .and_then(|workspace| workspace.working_copy.as_mut())
                {
                    match copy
                        .make_private()
                        .and_then(|_| copy.clear_history(&browser.index))
                    {
                        Ok((saved, backup)) => {
                            self.browser.history.invalidate();
                            if self.adopt_saved_copy(ctx, saved, Some(&backup))
                                && let Some(notice) = &mut self.notice
                                && !notice.error
                            {
                                notice.message = format!(
                                    "{} {}",
                                    language.text("Removed all versions."),
                                    notice.message
                                );
                            }
                            return false;
                        }
                        Err(error) => {
                            browser.error = Some(format!(
                                "{}. {error}",
                                language.text("Could not remove versions")
                            ));
                        }
                    }
                }
            }
            Choice::Remove(Removal::Selected(ids)) => {
                if browser.source.is_some()
                    && self.history_editable()
                    && let Some(workspace) = &mut self.workspace
                {
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    let removed = workspace
                        .working_copy
                        .as_mut()
                        .expect("editable history has a working copy")
                        .remove_versions(&browser.index, &ids);
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    let removed = ndms_history::remove_versions(
                        workspace.session.document().root(),
                        &browser.index,
                        &ids,
                    );
                    match removed {
                        Ok(index) => {
                            browser.graph = graph::Graph::new(&index.versions);
                            browser.index = index;
                            browser.select(None);
                            self.status(language.text("Removed versions from history"));
                        }
                        Err(error) => {
                            browser.error = Some(format!(
                                "{}. {error}",
                                language.text("Could not remove versions")
                            ));
                        }
                    }
                }
            }
            Choice::Close => return false,
        }
        true
    }
}
