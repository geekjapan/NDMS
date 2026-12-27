// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's HistoryView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Button, Context, Label, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2,
};
use ndms_history::{HistoryIndex, VersionAnnotation};

use crate::settings::Language;
use crate::theme::{AMBER, DANGER, SUBTLE, quiet_button, secondary, strong};
use crate::{Action, Desktop, Modal, Transition, files};

mod graph;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;

pub(crate) struct HistoryBrowser {
    index: HistoryIndex,
    graph: graph::Graph,
    selected: Option<usize>,
    starred_only: bool,
    scroll_to: Option<usize>,
    draft: Option<Draft>,
    confirm_switch: bool,
    error: Option<String>,
}

struct Draft {
    label: String,
    note: String,
}

enum Choice {
    Copy(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Switch(String),
    Annotate(String, VersionAnnotation),
    Close,
}

impl HistoryBrowser {
    pub(crate) fn new(index: HistoryIndex) -> Self {
        Self {
            graph: graph::Graph::new(&index.versions),
            index,
            selected: None,
            starred_only: false,
            scroll_to: None,
            draft: None,
            confirm_switch: false,
            error: None,
        }
    }

    fn title(&self, version: usize, language: Language) -> String {
        let saved = &self.index.versions[version];
        saved
            .label
            .as_deref()
            .or_else(|| saved.note.as_deref().and_then(|note| note.lines().next()))
            .map_or_else(
                || format!("{} {}", language.text("Version"), version + 1),
                str::to_owned,
            )
    }

    fn show(&mut self, ui: &mut Ui, language: Language, can_switch: bool) -> Option<Choice> {
        let tr = |s: &'static str| language.text(s);
        ui.set_width(460.0);
        ui.label(strong(tr("Version history"), 21.0));
        if self.index.versions.is_empty() {
            ui.label(secondary(tr(
                "No saved versions. Use File → Save version as… to record one.",
            )));
        } else {
            self.confirm_switch &= can_switch;
            let browsing = self.draft.is_none() && !self.confirm_switch;
            if ui
                .add_enabled(
                    browsing,
                    egui::Checkbox::new(&mut self.starred_only, tr("Starred only")),
                )
                .changed()
                && self.starred_only
                && self
                    .selected
                    .is_some_and(|row| !self.index.versions[self.graph.rows[row].version].starred)
            {
                self.select(None);
            }
            ui.add_enabled_ui(browsing, |ui| self.rows(ui, language));
        }

        if let Some(choice) = self.details(ui, language, can_switch) {
            return Some(choice);
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(DANGER));
        }
        ui.add(quiet_button(tr("Close")))
            .clicked()
            .then_some(Choice::Close)
    }

    fn rows(&mut self, ui: &mut Ui, language: Language) {
        const HEIGHT: f32 = 24.0;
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
            return;
        }
        let lane_width = if self.starred_only {
            12.0
        } else {
            (120.0 / self.graph.lanes as f32).min(12.0)
        };
        let graph_width = if self.starred_only {
            12.0
        } else {
            lane_width * self.graph.lanes as f32
        };
        let mut selected = self.selected;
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
                        [ui.available_width(), HEIGHT],
                        Button::selectable(selected == Some(row), caption).truncate(),
                    );
                    if response.clicked() {
                        selected = Some(row);
                    }
                    response.on_hover_text(&version.created_at);
                });
            }
        });
        if selected != self.selected {
            self.select(selected);
        }
    }

    fn details(&mut self, ui: &mut Ui, language: Language, can_switch: bool) -> Option<Choice> {
        let row = self.selected?;
        let item = &self.graph.rows[row];
        let version = &self.index.versions[item.version];
        let tr = |s: &'static str| language.text(s);
        ui.separator();
        ui.add(Label::new(strong(self.title(item.version, language), 15.0)).truncate());
        ui.label(secondary(&version.created_at));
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
            ui.label(tr("Switch this working copy to the selected version? The previous copy will be kept beside it."));
            return ui
                .horizontal(|ui| {
                    if ui.add(quiet_button(tr("Cancel"))).clicked() {
                        self.confirm_switch = false;
                    }
                    ui.add(quiet_button(tr("Switch version")))
                        .clicked()
                        .then(|| Choice::Switch(version.id.clone()))
                })
                .inner;
        }
        if let Some(note) = &version.note {
            egui::ScrollArea::vertical()
                .id_salt("saved-note")
                .max_height(56.0)
                .show(ui, |ui| ui.label(note));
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
            if ui.add(quiet_button(tr("Open copy…"))).clicked() {
                return Some(Choice::Copy(version.id.clone()));
            }
            if can_switch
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
                    self.draft = Some(Draft {
                        label: version.label.clone().unwrap_or_default(),
                        note: version.note.clone().unwrap_or_default(),
                    });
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

    fn select(&mut self, row: Option<usize>) {
        self.selected = row;
        self.confirm_switch = false;
        self.draft = None;
        self.error = None;
    }
}

impl Desktop {
    pub(super) fn show_version_history(
        &mut self,
        ctx: &Context,
        actions: &mut Vec<Action>,
        mut browser: Box<HistoryBrowser>,
    ) {
        let language = self.settings.preview().language;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let target = self
            .workspace
            .as_ref()
            .filter(|w| {
                !w.session.is_dirty()
                    && !self.recording.busy()
                    && self.export.is_none()
                    && self.after_export.is_none()
            })
            .and_then(|w| w.working_copy.as_ref());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let can_switch = target.is_some();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let can_switch = false;
        let result = egui::Modal::new("version-history".into())
            .show(ctx, |ui| browser.show(ui, language, can_switch));
        match result.inner {
            Some(Choice::Copy(id)) => {
                if let Some(destination) = files::choose_destination(
                    language.text("Save version as a new project"),
                    &format!("{} version", self.title()),
                    "nota",
                    self.parent(),
                ) {
                    actions.push(Action::Transition(Transition::Checkout { id, destination }));
                    return;
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Some(Choice::Switch(id)) => {
                browser.confirm_switch = false;
                if let Some(copy) = target {
                    match copy.switch_version(&browser.index, &id) {
                        Ok((document, backup)) => {
                            self.replace(document, ctx);
                            self.restore_custom_approvals();
                            self.status(format!(
                                "{} {}",
                                language.text("Previous copy saved at"),
                                backup.display()
                            ));
                            self.update_save_location(false);
                            return;
                        }
                        Err(error) => {
                            browser.error = Some(format!(
                                "{} — {error}",
                                language.text("Could not switch versions")
                            ))
                        }
                    }
                }
            }
            Some(Choice::Annotate(id, annotation)) => {
                let Some(workspace) = &mut self.workspace else {
                    return;
                };
                let path = workspace.session.document().root();
                if path.as_os_str().is_empty() {
                    return;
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
                        let selected = browser.selected.filter(|&row| {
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
            Some(Choice::Close) => return,
            None if result.should_close() => return,
            None => {}
        }
        self.modal = Some(Modal::Versions(browser));
    }
}
