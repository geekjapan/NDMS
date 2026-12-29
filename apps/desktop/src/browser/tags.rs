// SPDX-License-Identifier: AGPL-3.0-only
// Tag palette adapted from Nota TagEditorWindow.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Button, Color32, RichText, Stroke, Ui};
use serde::{Deserialize, Serialize};

use super::library::normalize;
use crate::{settings::Translation, theme, workspace_ui::project_focus};

const PALETTE: [(&str, [u8; 3]); 10] = [
    ("Gold", [0xC8, 0xA2, 0x4B]),
    ("Red", [0xE0, 0x55, 0x4E]),
    ("Orange", [0xE0, 0x8A, 0x3C]),
    ("Yellow", [0xE0, 0xC2, 0x4E]),
    ("Green", [0x6F, 0xB8, 0x6F]),
    ("Cyan", [0x4E, 0xA6, 0xC8]),
    ("Blue", [0x5A, 0x7D, 0xE0]),
    ("Purple", [0x9A, 0x6F, 0xE0]),
    ("Pink", [0xD0, 0x6F, 0xB0]),
    ("Gray", [0x8A, 0x8F, 0x98]),
];

#[derive(Clone, Deserialize, Serialize)]
struct Tag {
    title: String,
    color: [u8; 3],
    /// Grows with every new tag. Tags saved before it was kept share 0 and sort by title.
    #[serde(default)]
    made: u64,
}

impl Tag {
    fn order(&self) -> (u64, String) {
        (self.made, normalize(&self.title))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stored {
    tags: BTreeMap<String, BTreeSet<String>>,
    tag_definitions: BTreeMap<String, Tag>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(from = "Stored")]
pub(super) struct Library {
    tags: BTreeMap<String, BTreeSet<String>>,
    tag_definitions: BTreeMap<String, Tag>,
}

impl From<Stored> for Library {
    fn from(mut stored: Stored) -> Self {
        for name in stored.tags.values().flatten() {
            stored
                .tag_definitions
                .entry(name.clone())
                .or_insert_with(|| Tag {
                    title: name.clone(),
                    color: PALETTE[0].1,
                    made: 0,
                });
        }
        Self {
            tags: stored.tags,
            tag_definitions: stored.tag_definitions,
        }
    }
}

impl Library {
    pub(super) fn assigned(&self, key: &str, id: &str) -> bool {
        self.tags.get(key).is_some_and(|ids| ids.contains(id))
    }

    pub(super) fn tagged(&self) -> impl Iterator<Item = &str> {
        self.tags.keys().map(String::as_str)
    }

    #[cfg(test)]
    pub(super) fn tag_fixture(&mut self, key: &str, title: &str) {
        let id = self.save_tag(None, title, PALETTE[0].1).unwrap();
        self.change_assignment(key, &id);
    }

    pub(super) fn assigned_tags(&self, key: &str) -> impl Iterator<Item = (&str, Color32)> {
        let mut tags: Vec<_> = self
            .tags
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|id| self.tag_definitions.get(id))
            .collect();
        tags.sort_by_cached_key(|tag| tag.order());
        tags.into_iter().map(|tag| {
            let [r, g, b] = tag.color;
            (tag.title.as_str(), Color32::from_rgb(r, g, b))
        })
    }

    /// The tags in the order in which they were made, as IBrowserLibrary.Tags lists them.
    fn choices(&self) -> Vec<(&str, &Tag)> {
        let mut tags: Vec<_> = self
            .tag_definitions
            .iter()
            .map(|(id, tag)| (id.as_str(), tag))
            .collect();
        tags.sort_by_cached_key(|(_, tag)| tag.order());
        tags
    }

    fn change_assignment(&mut self, key: &str, id: &str) {
        let assigned = self.tags.entry(key.into()).or_default();
        if !assigned.remove(id) {
            assigned.insert(id.into());
        }
        if assigned.is_empty() {
            self.tags.remove(key);
        }
    }

    fn save_tag(
        &mut self,
        id: Option<&str>,
        title: &str,
        color: [u8; 3],
    ) -> Result<String, &'static str> {
        let title = title.trim();
        let normalized = normalize(title);
        if normalized.trim().is_empty() {
            return Err("Enter a tag name.");
        }
        if self.tag_definitions.iter().any(|(key, other)| {
            Some(key.as_str()) != id && normalize(&other.title).trim() == normalized.trim()
        }) {
            return Err("A tag with that name already exists.");
        }
        let id = id.map(str::to_owned).unwrap_or_else(|| {
            (1..)
                .map(|n| format!("tag-{n}"))
                .find(|id| !self.tag_definitions.contains_key(id))
                .expect("available tag ID")
        });
        let made = self.tag_definitions.get(&id).map_or_else(
            || {
                1 + self
                    .tag_definitions
                    .values()
                    .map(|tag| tag.made)
                    .max()
                    .unwrap_or(0)
            },
            |tag| tag.made,
        );
        self.tag_definitions.insert(
            id.clone(),
            Tag {
                title: title.into(),
                color,
                made,
            },
        );
        Ok(id)
    }

    fn delete(&mut self, id: &str) {
        self.tag_definitions.remove(id);
        self.tags.retain(|_, assigned| {
            assigned.remove(id);
            !assigned.is_empty()
        });
    }

    pub(super) fn assignment_menu(&mut self, ui: &mut Ui, key: &str, editor: &mut Editor) -> bool {
        let tr = &Translation::shared(ui.ctx());
        let mut change = None;
        let menu = ui.menu_button(tr.text("Tags"), |ui| {
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    for (id, tag) in self.choices() {
                        let assigned = self.assigned(key, id);
                        if tag_button(ui, &tag.title, Some(tag.color), assigned).clicked() {
                            change = Some(id.to_owned());
                            ui.close();
                        }
                    }
                });
            if ui.button(tr.text("New tag…")).clicked() {
                editor.open_for(key);
                ui.close();
            }
            if ui.button(tr.text("Edit Tags")).clicked() {
                editor.open = true;
                ui.close();
            }
        });
        project_focus(ui, menu.response).widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tr.text("Tags"))
        });
        if let Some(id) = change {
            self.change_assignment(key, &id);
            return true;
        }
        false
    }
}

#[derive(Clone, Default, PartialEq)]
pub(super) enum Filter {
    #[default]
    All,
    Favorites,
    Tag(String),
}

impl Filter {
    pub(super) fn matches(&self, library: &Library, key: &str, favorite: bool) -> bool {
        match self {
            Self::All => true,
            Self::Favorites => favorite,
            Self::Tag(id) => library.assigned(key, id),
        }
    }

    pub(super) fn retain_known(&mut self, library: &Library) {
        if matches!(self, Self::Tag(id) if !library.tag_definitions.contains_key(id)) {
            *self = Self::All;
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, library: &Library) {
        let tr = &Translation::shared(ui.ctx());
        self.retain_known(library);
        let choices = library.choices();
        let chips: Vec<_> = std::iter::once((tr.text("Favorites"), None))
            .chain(
                choices
                    .iter()
                    .map(|(id, tag)| (tag.title.as_str(), Some((*id, tag.color)))),
            )
            .collect();
        const GAP: f32 = 5.0;
        const HEIGHT: f32 = 20.0;
        let padding = 2.0 * ui.spacing().button_padding.x;
        let width = |text: &str| {
            egui::WidgetText::from(text)
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Button,
                )
                .size()
                .x
                + padding
        };
        let widths: Vec<_> = chips.iter().map(|(title, _)| width(title)).collect();
        let available = ui.available_width();
        let mut visible = widths.len();
        if widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32 > available {
            let reserve = width(&format!("+{}", chips.len()));
            let mut used = reserve;
            visible = widths
                .iter()
                .take_while(|&&width| {
                    used += width + GAP;
                    used <= available
                })
                .count();
        }

        let mut clicked = None;
        let mut show_chip = |ui: &mut Ui, &(title, tag): &(&str, Option<(&str, [u8; 3])>)| {
            let selected = match tag {
                Some((id, _)) => matches!(self, Self::Tag(active) if active == id),
                None => *self == Self::Favorites,
            };
            let response = tag_button(ui, title, tag.map(|(_, color)| color), selected);
            if project_focus(ui, response).clicked() {
                clicked = Some(if selected {
                    Self::All
                } else {
                    tag.map_or(Self::Favorites, |(id, _)| Self::Tag(id.into()))
                });
                true
            } else {
                false
            }
        };
        ui.allocate_ui_with_layout(
            egui::vec2(available, HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.spacing_mut().interact_size.y = HEIGHT;
                ui.spacing_mut().button_padding.y = 1.0;
                ui.shrink_clip_rect(ui.max_rect());
                let (shown, hidden) = chips.split_at(visible);
                for chip in shown {
                    show_chip(ui, chip);
                }
                if !hidden.is_empty() {
                    let overflow = ui.menu_button(format!("+{}", hidden.len()), |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for chip in hidden {
                                    if show_chip(ui, chip) {
                                        ui.close();
                                    }
                                }
                            });
                    });
                    project_focus(
                        ui,
                        overflow.response.on_hover_text(tr.text("More tag filters")),
                    );
                }
            },
        );
        if let Some(filter) = clicked {
            *self = filter;
        }
    }
}

fn tag_button(ui: &mut Ui, label: &str, color: Option<[u8; 3]>, selected: bool) -> egui::Response {
    let mut button = Button::selectable(selected, label)
        .frame_when_inactive(color.is_some() || selected)
        .truncate();
    if let Some([r, g, b]) = color {
        button = button.stroke(Stroke::new(1.0, Color32::from_rgb(r, g, b)));
    }
    let response = ui.add(button).on_hover_text(label);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    response
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) open: bool,
    draft: Option<Draft>,
}

struct Draft {
    id: Option<String>,
    assign_to: Option<String>,
    title: String,
    color: [u8; 3],
    error: Option<&'static str>,
    confirm_delete: bool,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            id: None,
            assign_to: None,
            title: String::new(),
            color: PALETTE[0].1,
            error: None,
            confirm_delete: false,
        }
    }
}

impl Editor {
    fn open_for(&mut self, key: &str) {
        self.open = true;
        self.draft = Some(Draft {
            assign_to: Some(key.into()),
            ..Default::default()
        });
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, library: &mut Library) -> bool {
        let tr = &Translation::shared(ctx);
        if !self.open {
            return false;
        }
        let mut changed = false;
        let modal = egui::Modal::new("browser-tag-editor".into()).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(tr.text("Edit Tags"));
            ui.add_space(4.0);
            let selected = self.draft.as_ref().and_then(|draft| draft.id.as_deref());
            let mut edit = None;
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .show(ui, |ui| {
                    for (id, tag) in library.choices() {
                        if tag_button(ui, &tag.title, Some(tag.color), Some(id) == selected)
                            .clicked()
                        {
                            edit = Some(Draft {
                                id: Some(id.into()),
                                title: tag.title.clone(),
                                color: tag.color,
                                ..Default::default()
                            });
                        }
                    }
                });
            if ui.button(tr.text("Add tag")).clicked() {
                edit = Some(Draft::default());
            }
            if let Some(edit) = edit {
                self.draft = Some(edit);
            }
            if let Some(draft) = &mut self.draft {
                ui.separator();
                let label = ui.label(tr.text("Name"));
                let name = theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut draft.title).desired_width(300.0),
                )
                .labelled_by(label.id);
                let submit =
                    name.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                project_focus(ui, name);
                ui.label(tr.text("Color"));
                ui.horizontal_wrapped(|ui| {
                    for (label, color) in PALETTE {
                        let response =
                            tag_button(ui, tr.text(label), Some(color), draft.color == color);
                        if project_focus(ui, response).clicked() {
                            draft.color = color;
                        }
                    }
                });
                if let Some(error) = draft.error {
                    ui.label(RichText::new(tr.text(error)).color(theme::WARNING));
                }
                let mut finish = false;
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr.text("Save tag")).clicked() || submit {
                        match library.save_tag(draft.id.as_deref(), &draft.title, draft.color) {
                            Ok(id) => {
                                if let Some(key) = &draft.assign_to {
                                    library.change_assignment(key, &id);
                                }
                                changed = true;
                                finish = true;
                            }
                            Err(error) => draft.error = Some(error),
                        }
                    }
                    if draft.id.is_some() && ui.button(tr.text("Delete tag…")).clicked() {
                        draft.confirm_delete = true;
                    }
                });
                if draft.confirm_delete
                    && let Some(id) = draft.id.as_deref()
                {
                    ui.label(tr.text("Delete this tag and clear its assignments?"));
                    if ui.button(tr.text("Delete tag")).clicked() {
                        library.delete(id);
                        changed = true;
                        finish = true;
                    }
                }
                if finish {
                    self.draft = None;
                }
            }
            ui.button(tr.text("Close")).clicked()
        });
        if modal.inner || modal.should_close() {
            *self = Self::default();
        }
        changed
    }
}

#[cfg(test)]
#[path = "tag_tests.rs"]
mod tests;
