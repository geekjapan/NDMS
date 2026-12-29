// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ControllerMappingWindow. Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Key};

use super::Role;
use super::functions::{Function, commands};

pub(super) fn covers(role: Role, other: Role) -> bool {
    role == other || matches!(role, Role::Pair(pair) if pair.roles().contains(&other))
}

#[derive(Default)]
pub(super) struct Picker {
    query: String,
    selected: usize,
    focused: bool,
}

impl Picker {
    fn matches(&self, assigned: impl Iterator<Item = Role> + Clone) -> Vec<Function> {
        let query = self.query.trim().to_lowercase();
        let mut commands: Vec<_> = commands()
            .filter(|f| !assigned.clone().any(|role| covers(role, f.role)))
            .filter(|f| {
                [f.title, f.category, f.id]
                    .iter()
                    .any(|field| field.to_lowercase().contains(&query))
            })
            .collect();
        commands.sort_by_key(|f| (f.category, f.title));
        commands
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        assigned: impl Iterator<Item = Role> + Clone,
    ) -> Option<Role> {
        let search =
            ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(loc("Search commands")));
        if !self.focused {
            search.request_focus();
            self.focused = true;
        }
        if search.changed() {
            self.selected = 0;
        }
        let commands = self.matches(assigned);
        if commands.is_empty() {
            ui.label(loc("No matching commands."));
            return None;
        }
        let (up, down, enter) = ui.input(|input| {
            (
                input.key_pressed(Key::ArrowUp),
                input.key_pressed(Key::ArrowDown),
                input.key_pressed(Key::Enter),
            )
        });
        if search.has_focus() || search.lost_focus() {
            if up {
                self.selected = self.selected.saturating_sub(1);
            }
            if down {
                self.selected += 1;
            }
            self.selected = self.selected.min(commands.len() - 1);
            if enter {
                return Some(commands[self.selected].role);
            }
        }
        let mut picked = None;
        egui::ScrollArea::vertical()
            .id_salt("command-list")
            .max_height(185.0)
            .show(ui, |ui| {
                egui::Grid::new("controller-commands")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong(loc("Command"));
                        ui.strong(loc("Category"));
                        ui.end_row();
                        for (index, f) in commands.iter().enumerate() {
                            let row = ui
                                .selectable_label(index == self.selected, f.title)
                                .on_hover_text(f.id);
                            if row.clicked() {
                                picked = Some(f.role);
                            }
                            if index == self.selected && (up || down || search.changed()) {
                                row.scroll_to_me(None);
                            }
                            ui.weak(f.category);
                            ui.end_row();
                        }
                    });
            });
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ProfileAction, functions::Pair};
    use super::*;
    #[test]
    fn f1055_command_filter_finds_category_title_or_id_and_excludes_both_halves() {
        let assigned = [Role::Pair(Pair::History)].into_iter();
        for query in ["EDIT", "  edit.redo ", "Undo"] {
            let picker = Picker {
                query: query.into(),
                ..Default::default()
            };
            let commands = picker.matches(assigned.clone());
            assert!(
                !commands
                    .iter()
                    .any(|f| f.title == "Undo" || f.title == "Redo")
            );
            assert_eq!(commands.is_empty(), query != "EDIT");
        }
        for query in ["session", "Launch or stop", "toggleSlot"] {
            let picker = Picker {
                query: query.into(),
                ..Default::default()
            };
            let commands = picker.matches(assigned.clone());
            assert!(
                commands
                    .iter()
                    .any(|f| f.role == Role::Action(ProfileAction::ToggleSlot))
            );
            if query == "session" {
                assert!(
                    commands
                        .iter()
                        .any(|f| f.category == "View" && f.id == "view.session")
                );
            } else {
                assert!(commands.iter().all(|f| f.category == "Session"));
            }
        }
    }
}
