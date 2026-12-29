// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Key, Modifiers, Pos2, Sense, Ui};
use ndms_session::device_patch::{Definition, DevicePatch};

use super::super::faceplate::release_position;
use super::{project_focus, theme};

#[derive(Default)]
pub(super) struct Palette {
    open: bool,
    query: String,
    group: String,
    index: usize,
}

pub(super) struct Placement<'a> {
    pub definition: &'a Definition,
    pub drop: Option<Pos2>,
}

impl Palette {
    pub(super) fn show<'a>(
        &mut self,
        ui: &mut Ui,
        patch: &DevicePatch,
        definitions: &'a [Definition],
    ) -> Option<Placement<'a>> {
        let search = ui.make_persistent_id("patch-palette-search");
        ui.horizontal_wrapped(|ui| {
            let toggle = ui.selectable_label(self.open, loc("Add box"));
            if project_focus(ui, toggle).clicked() {
                self.open = !self.open;
                if self.open {
                    ui.memory_mut(|m| m.request_focus(search));
                }
            }
            ui.strong(patch.name());
        });
        if !self.open {
            return None;
        }
        let focused = ui.memory(|m| m.has_focus(search));
        let key = |key| focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let step = isize::from(key(Key::ArrowDown)) - isize::from(key(Key::ArrowUp));
        let enter = key(Key::Enter);
        if key(Key::Escape) {
            self.query.clear();
        }
        let field = theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .id(search)
                .return_key(None)
                .hint_text(loc("Find a box to add"))
                .desired_width(f32::INFINITY),
        );
        field.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, loc("Find a box to add"))
        });
        let mut groups = vec![""];
        for def in definitions {
            if !groups.contains(&def.group.as_str()) {
                groups.push(&def.group);
            }
        }
        let mut reset = field.changed();
        ui.horizontal_wrapped(|ui| {
            for group in groups {
                let label = if group.is_empty() {
                    "All"
                } else {
                    group.rsplit('·').next().unwrap().trim()
                };
                let active = group == self.group;
                let button = ui.selectable_label(active, label);
                if project_focus(ui, button).clicked() {
                    self.group = if active {
                        String::new()
                    } else {
                        group.to_owned()
                    };
                    reset = true;
                }
            }
        });
        let query = self.query.trim().to_lowercase();
        let matches: Vec<_> = definitions
            .iter()
            .filter(|def| {
                def.key != "script"
                    && (self.group.is_empty() || self.group == def.group)
                    && [&def.key, def.title, def.description]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query))
            })
            .collect();
        if matches.is_empty() {
            ui.label(loc("No matching boxes."));
            return None;
        }
        self.index = if reset {
            0
        } else {
            self.index
                .saturating_add_signed(step)
                .min(matches.len() - 1)
        };
        let mut placement = None;
        egui::ScrollArea::vertical()
            .id_salt("patch-box-types")
            .max_height(92.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (index, def) in matches.iter().enumerate() {
                        let unique = matches!(
                            def.key.as_str(),
                            "audio.in" | "audio.out" | "midi.in" | "voice.note"
                        );
                        let enabled =
                            !unique || !patch.blocks.iter().any(|b| b.block_type == def.key);
                        let button = egui::Button::new(format!("Add {}", def.title))
                            .selected(self.index == index)
                            .sense(Sense::click_and_drag());
                        let button = ui.add_enabled(enabled, button);
                        let button = project_focus(ui, button)
                            .on_hover_text(format!("{} · {}", def.key, def.description))
                            .on_disabled_hover_text(loc("This box is already on the board."));
                        if self.index == index && (reset || step != 0) {
                            button.scroll_to_me(None);
                        }
                        if button.clicked() || (enabled && enter && self.index == index) {
                            placement = Some(Placement {
                                definition: def,
                                drop: None,
                            });
                        } else if button.drag_stopped_by(egui::PointerButton::Primary)
                            && let Some(pos) = release_position(ui.ctx())
                        {
                            placement = Some(Placement {
                                definition: def,
                                drop: Some(pos),
                            });
                        }
                    }
                });
            });
        ui.label(theme::secondary(matches[self.index].description));
        if placement.is_some() {
            self.open = false;
        }
        placement
    }
}
